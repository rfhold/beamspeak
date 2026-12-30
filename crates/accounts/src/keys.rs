use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use axum::{Json, body::Bytes, extract::State, response::Response};
use beamspeak_protocol::{self as pb, KeyAnswer, KeyOwner, KeyRequest, Message, Prekey};
use beamspeak_store::{ABSENT, ATTEMPTS, Entry};
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::contacts::are_contacts;
use crate::{Shared, Store, bad, cors, hex, parse_hex, store::Record};

type Id = [u8; 32];
const SKEW_MS: u64 = 300_000;
const PER_MINUTE: u8 = 60;

pub(super) async fn request(State(service): Shared, body: Bytes) -> Response {
    let issuer = service.issuer.public_key().to_bytes();
    let answer = exchange(&service.store, issuer, &body).await;
    cors(
        answer
            .map(|answer| Json(json!({"answer": hex(&answer.encode_to_vec())})))
            .map_err(|_| bad("could not exchange device keys")),
    )
}

fn id(bytes: &[u8]) -> Result<Id> {
    Ok(bytes.try_into()?)
}

pub(crate) fn now_ms() -> Result<u64> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(now.as_millis() as u64)
}

/// What every request of a device has.
pub(crate) struct Signed<'a> {
    pub device: &'a [u8],
    pub account: &'a [u8],
    pub issuer: &'a [u8],
    pub time_ms: u64,
    pub nonce: &'a [u8],
    pub signature: &'a [u8],
    pub payload: Vec<u8>,
}

impl Signed<'_> {
    /// The account and the device that asks, and how many keys are left of it.
    pub async fn check(&self, store: &Store, issuer: Id, now: u64) -> Result<(Id, Id, usize)> {
        let (device, account) = (id(self.device)?, id(self.account)?);
        ensure!(id(self.issuer)? == issuer && self.nonce.len() == 32);
        ensure!(self.time_ms.abs_diff(now) <= SKEW_MS);
        let signature = Signature::from_slice(self.signature)?;
        VerifyingKey::from_bytes(&device)?.verify_strict(&self.payload, &signature)?;
        let (owner, remaining) = store.linked_device(&device).await?.context("signed out")?;
        ensure!(owner.id == account && owner.named && !owner.blocked);
        Ok((account, device, remaining))
    }
}

async fn exchange(store: &Store, issuer: Id, body: &[u8]) -> Result<KeyAnswer> {
    ensure!(body.len() <= 8192);
    let bytes = parse_hex(std::str::from_utf8(body)?).context("expected hex")?;
    let request = KeyRequest::decode(bytes.as_slice())?;
    let signed = Signed {
        device: &request.device,
        account: &request.account,
        issuer: &request.issuer,
        time_ms: request.time_ms,
        nonce: &request.nonce,
        signature: &request.signature,
        payload: pb::key_request_payload(&request),
    };
    let now = now_ms()?;
    let (account, device, remaining) = signed.check(store, issuer, now).await?;
    let rate = ("keyrate", PER_MINUTE);
    admit(store, rate, account, &device, &request.nonce, now).await?;

    if request.publish.is_empty() {
        ensure!(!request.replace);
        return claim(store, account, device, request.claim, now / 1000).await;
    }
    ensure!(request.claim.is_empty() && request.publish.len() <= pb::MAX_PREKEYS);
    let mut keys = Vec::new();
    for key in request.publish {
        let key = id(&key)?;
        ensure!(canonical(&key) && !keys.contains(&key));
        keys.push(key);
    }
    if !request.replace {
        keys.truncate(pb::MAX_PREKEYS.saturating_sub(remaining));
    }
    if keys.is_empty() {
        return Ok(KeyAnswer::default());
    }
    // Keep only an unlinked digest after use, even when the device is removed.
    // Reserve before publication: a failed write can waste a key, never reuse it.
    let reservations: Vec<_> = keys
        .iter()
        .map(|key| {
            let marker = format!("prekey.{}", hex(&Sha256::digest(key)));
            let entry = Entry {
                value: Vec::new(),
                revision: ABSENT,
                lifetime: None,
            };
            (marker, entry)
        })
        .collect();
    store.values().add(&reservations).await?;
    let (published, unused) = store
        .change(&account, |record| {
            let linked = active(record, &device)?;
            let queue = &mut linked.prekeys;
            let unused = queue
                .iter()
                .filter(|it| request.replace || it.0 <= now / 1000)
                .map(|it| Bytes::copy_from_slice(&it.1))
                .collect();
            queue.retain(|it| !request.replace && it.0 > now / 1000);
            let end = now / 1000 + pb::PRIVATE_SECONDS;
            let n = keys.len().min(pb::MAX_PREKEYS.saturating_sub(queue.len()));
            queue.extend(keys[..n].iter().map(|key| (end, *key)));
            Some((n as u32, unused))
        })
        .await?
        .context("cannot publish")?;
    Ok(KeyAnswer {
        published,
        unused,
        ..Default::default()
    })
}

// Require a unique X25519 encoding before checking for prior publication.
fn canonical(key: &Id) -> bool {
    let mut modulus = [0xff; 32];
    modulus[0] = 0xed;
    modulus[31] = 0x7f;
    *key != [0; 32] && key.iter().rev().lt(modulus.iter().rev())
}

async fn claim(
    store: &Store,
    account: Id,
    device: Id,
    participants: Vec<Bytes>,
    now: u64,
) -> Result<KeyAnswer> {
    ensure!((2..=10).contains(&participants.len()));
    let mut people = Vec::new();
    for person in participants {
        let person = id(&person)?;
        ensure!(!people.contains(&person));
        people.push(person);
    }
    ensure!(people.contains(&account));
    // Avoid consuming anyone's keys for a group known to be unavailable.
    let mut records = Vec::new();
    for person in &people {
        let (record, _) = store.load(person).await?.context("missing account")?;
        let mut devices = record.devices.iter();
        ensure!(person == &account || devices.any(|it| it.prekeys.iter().any(|key| key.0 > now)));
        records.push((*person, record));
    }
    ensure!(are_contacts(&records));
    let mut answer = KeyAnswer::default();
    for person in people {
        let owner = store
            .change(&person, |record| {
                if record.blocked || !record.named {
                    return None;
                }
                if person == account {
                    active(record, &device)?;
                }
                let keys: Vec<_> = record
                    .devices
                    .iter_mut()
                    .filter(|it| it.key != device)
                    .filter_map(|it| {
                        let index = it.prekeys.iter().position(|key| key.0 > now)?;
                        Some(Prekey {
                            device: Bytes::copy_from_slice(&it.key),
                            key: Bytes::copy_from_slice(&it.prekeys.remove(index).1),
                        })
                    })
                    .collect();
                (person == account || !keys.is_empty()).then(|| KeyOwner {
                    account: Bytes::copy_from_slice(&person),
                    handle: record.name.clone(),
                    keys,
                })
            })
            .await?
            .context("no keys")?;
        for key in &owner.keys {
            ensure!(store.leads_to(&key.device, &person).await?);
        }
        answer.people.push(owner);
    }
    ensure!(store.leads_to(&device, &account).await?);
    Ok(answer)
}

fn active<'a>(record: &'a mut Record, device: &Id) -> Option<&'a mut crate::store::Device> {
    if !record.named || record.blocked {
        return None;
    }
    record.devices.iter_mut().find(|it| &it.key == device)
}

/// Limits how often an account can ask for something in a minute, and accepts
/// each request only once.
pub(crate) async fn admit(
    store: &Store,
    (kind, limit): (&str, u8),
    account: Id,
    device: &[u8],
    nonce: &[u8],
    now: u64,
) -> Result<()> {
    let values = store.values();
    let bucket = format!("{kind}.{}.{}", hex(&account), now / 60_000);
    for _ in 0..ATTEMPTS {
        let (revision, count) = match values.get(&bucket).await? {
            None => (ABSENT, 0),
            Some(entry) => (
                entry.revision,
                *entry.value.first().context("invalid count")?,
            ),
        };
        ensure!(count < limit);
        if values
            .put(
                &bucket,
                &[count + 1],
                revision,
                Some(Duration::from_secs(61)),
            )
            .await?
            .is_some()
        {
            let name = format!("keynonce.{}.{}", hex(device), hex(nonce));
            // A timestamp may be five minutes ahead on first use.
            let lifetime = Duration::from_millis(2 * SKEW_MS + 2000);
            ensure!(
                values
                    .put(&name, b"", ABSENT, Some(lifetime))
                    .await?
                    .is_some()
            );
            return Ok(());
        }
    }
    bail!("too many requests")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{path::Path, sync::Arc};

    use axum::http::{StatusCode, header};
    use beamspeak_pass::Issuer;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::Value;

    use super::*;

    pub const ANN: Id = [1; 32];
    pub const BOB: Id = [2; 32];

    pub fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    pub fn device(seed: u8) -> Id {
        key(seed).verifying_key().to_bytes()
    }

    pub fn config() -> crate::Config {
        crate::Config {
            url: "https://accounts.example.org".into(),
            domain: "example.org".into(),
            servers: vec!["wss://chat.example.org".into()],
            issuer: Issuer::from_seed([9; 32]),
            fetch: Arc::new(|_| panic!("unexpected fetch")),
        }
    }

    pub async fn fixture() -> Store {
        let store = Store::open(":memory:", Path::new("")).await.unwrap();
        for (account, name, seed) in [(ANN, "Ann", 1), (BOB, "Bob", 2)] {
            let mut record = Record {
                name: name.into(),
                named: true,
                ..Default::default()
            };
            let other = if account == ANN { BOB } else { ANN };
            record.contacts.accepts = [other].into();
            let path = format!("account.{}", hex(&account));
            store
                .values()
                .set(&path, &serde_json::to_vec(&record).unwrap())
                .await
                .unwrap();
            store
                .link_device(&account, &device(seed), "Phone")
                .await
                .unwrap();
        }
        store
    }

    pub fn bytes(id: Id) -> Bytes {
        Bytes::copy_from_slice(&id)
    }

    fn publish(seed: u8, account: Id, keys: &[u8]) -> KeyRequest {
        KeyRequest {
            device: bytes(device(seed)),
            account: bytes(account),
            issuer: bytes(device(9)),
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            nonce: bytes(crate::random().unwrap()),
            publish: keys.iter().map(|&k| bytes([k; 32])).collect(),
            ..Default::default()
        }
    }

    fn claim() -> KeyRequest {
        KeyRequest {
            claim: vec![bytes(ANN), bytes(BOB)],
            ..publish(1, ANN, &[])
        }
    }

    fn signed(seed: u8, mut request: KeyRequest) -> Bytes {
        let signature = key(seed).sign(&pb::key_request_payload(&request));
        request.signature = Bytes::copy_from_slice(&signature.to_bytes());
        hex(&request.encode_to_vec()).into()
    }

    async fn send(store: &Store, seed: u8, request: KeyRequest) -> Result<KeyAnswer> {
        exchange(store, device(9), &signed(seed, request)).await
    }

    #[tokio::test]
    async fn sqlite_rolls_back_the_whole_reservation_on_a_duplicate() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[11])).await.unwrap();
        assert!(send(&store, 2, publish(2, BOB, &[12, 11])).await.is_err());
        let answer = send(&store, 2, publish(2, BOB, &[12])).await.unwrap();
        assert_eq!(answer.published, 1);
        assert!(send(&store, 2, publish(2, BOB, &[11])).await.is_err());
    }

    #[tokio::test]
    async fn a_reinstalled_device_retires_only_unused_keys() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[11, 12])).await.unwrap();
        let issued = send(&store, 1, claim()).await.unwrap();
        assert_eq!(issued.people[1].keys[0].key, bytes([11; 32]));
        let mut fresh = publish(2, BOB, &[13]);
        fresh.replace = true;
        let answer = send(&store, 2, fresh).await.unwrap();
        assert_eq!(answer.unused, [bytes([12; 32])]);
        let issued = send(&store, 1, claim()).await.unwrap();
        assert_eq!(issued.people[1].keys[0].key, bytes([13; 32]));
        assert!(send(&store, 1, claim()).await.is_err());
    }

    #[tokio::test]
    async fn restored_stores_wait_for_fresh_keys() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[11, 12])).await.unwrap();
        let backup = beamspeak_store::Store::memory().unwrap();
        beamspeak_store::copy(store.values(), &backup)
            .await
            .unwrap();
        let issued = send(&store, 1, claim()).await.unwrap();
        assert_eq!(issued.people[1].keys[0].key, bytes([11; 32]));
        let live = Store::start(store.values().clone(), Path::new(""))
            .await
            .unwrap();
        assert_eq!(live.linked_device(&device(2)).await.unwrap().unwrap().1, 1);

        let restored = beamspeak_store::Store::memory().unwrap();
        beamspeak_store::copy(&backup, &restored).await.unwrap();
        let restored = Store::start(restored, Path::new("")).await.unwrap();
        assert_eq!(
            restored.linked_device(&device(2)).await.unwrap().unwrap().1,
            0
        );
        assert!(send(&restored, 1, claim()).await.is_err());
        assert!(send(&restored, 2, publish(2, BOB, &[11])).await.is_err());
        send(&restored, 2, publish(2, BOB, &[13])).await.unwrap();
        let issued = send(&restored, 1, claim()).await.unwrap();
        assert_eq!(issued.people[1].keys[0].key, bytes([13; 32]));
    }

    #[tokio::test]
    async fn only_unused_expired_keys_can_be_forgotten() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[11, 12])).await.unwrap();
        store
            .change(&BOB, |record| {
                record.devices[0].prekeys[0].0 = 0;
                Some(())
            })
            .await
            .unwrap()
            .unwrap();
        let issued = send(&store, 1, claim()).await.unwrap();
        assert_eq!(issued.people[1].keys[0].key, bytes([12; 32]));
        let answer = send(&store, 2, publish(2, BOB, &[13])).await.unwrap();
        assert_eq!(answer.unused, [bytes([11; 32])]);
    }

    #[tokio::test]
    async fn pass_and_key_answers() {
        let store = fixture().await;
        let mut insecure = config();
        insecure.url = "http://accounts.example.org".into();
        assert!(crate::app(insecure, store.clone()).is_err());
        let mut insecure = config();
        insecure.servers.push("ws://chat.example.org".into());
        assert!(crate::app(insecure, store.clone()).is_err());
        let service = Arc::new(crate::service(config(), store.clone()).unwrap());
        store.link_device(&BOB, &device(3), "Empty").await.unwrap();
        send(&store, 2, publish(2, BOB, &[11, 12])).await.unwrap();
        store
            .link_device(&BOB, &device(2), "Relinked")
            .await
            .unwrap();
        store.rename(&BOB, "Robert").await.unwrap();
        let body = json!({"key": hex(&device(2))}).to_string();
        let answer = crate::issue(&service, body.as_bytes())
            .await
            .ok()
            .unwrap()
            .0;
        assert_eq!(answer["issuer"], hex(&device(9)));
        assert_eq!(answer["prekeys"], 2);
        let body = signed(1, claim());
        let response = request(State(service.clone()), body.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        let data = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let answer: Value = serde_json::from_slice(&data).unwrap();
        let data = parse_hex(answer["answer"].as_str().unwrap()).unwrap();
        let answer = KeyAnswer::decode(data.as_slice()).unwrap();
        assert_eq!(answer.people.len(), 2);
        assert!(answer.people[0].keys.is_empty());
        assert_eq!(answer.people[1].handle, "Robert");
        assert_eq!(
            answer.people[1].keys,
            [Prekey {
                device: bytes(device(2)),
                key: bytes([11; 32])
            }]
        );
        let replay = request(State(service), body).await;
        assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
        assert_eq!(replay.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(store.linked_device(&device(2)).await.unwrap().unwrap().1, 1);
        assert!(send(&store, 2, publish(2, BOB, &[11])).await.is_err());
    }

    #[tokio::test]
    async fn only_contacts_get_keys() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[11])).await.unwrap();
        store.end_contact(&BOB, &ANN, false).await.ok().unwrap();
        assert!(send(&store, 1, claim()).await.is_err());
        let unused = store.linked_device(&device(2)).await.unwrap().unwrap().1;
        assert_eq!(unused, 1);
    }

    #[tokio::test]
    async fn authorization_and_deletion() {
        let store = fixture().await;
        let upload = publish(2, BOB, &[10]);
        assert!(send(&store, 1, upload.clone()).await.is_err());
        assert!(send(&store, 1, publish(1, BOB, &[10])).await.is_err());
        assert!(send(&store, 3, publish(3, BOB, &[10])).await.is_err());
        let mut old = upload.clone();
        old.time_ms -= SKEW_MS + 1;
        assert!(send(&store, 2, old).await.is_err());
        let mut wrong = upload.clone();
        wrong.issuer = bytes(device(8));
        assert!(send(&store, 2, wrong).await.is_err());
        store.block(&BOB, true).await.unwrap();
        assert!(send(&store, 2, upload.clone()).await.is_err());
        store.block(&BOB, false).await.unwrap();
        send(&store, 2, upload).await.unwrap();
        store.block(&BOB, true).await.unwrap();
        assert!(send(&store, 1, claim()).await.is_err());
        store.block(&BOB, false).await.unwrap();
        store.remove_device(&BOB, &device(2)).await.unwrap();
        assert!(send(&store, 2, publish(2, BOB, &[11])).await.is_err());
        assert!(send(&store, 1, claim()).await.is_err());
        store.link_device(&BOB, &device(2), "Phone").await.unwrap();
        assert!(send(&store, 2, publish(2, BOB, &[10])).await.is_err());
        send(&store, 2, publish(2, BOB, &[11])).await.unwrap();
        store.delete_account(&BOB).await.unwrap();
        assert!(send(&store, 1, claim()).await.is_err());
        assert!(send(&store, 2, publish(2, BOB, &[12])).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_claims_spend_once() {
        let store = fixture().await;
        send(&store, 2, publish(2, BOB, &[42])).await.unwrap();
        let race = || {
            let store = store.clone();
            tokio::spawn(async move { send(&store, 1, claim()).await.is_ok() })
        };
        let (first, second) = tokio::join!(race(), race());
        assert_ne!(first.unwrap(), second.unwrap());
        assert!(send(&store, 1, claim()).await.is_err());
    }

    #[tokio::test]
    async fn batches_participants_and_request_rate_are_bounded() {
        let store = fixture().await;
        for keys in [&[1, 1][..], &[0], &[255]] {
            assert!(send(&store, 2, publish(2, BOB, keys)).await.is_err());
        }
        let keys = (1..=pb::MAX_PREKEYS as u8).collect::<Vec<_>>();
        send(&store, 2, publish(2, BOB, &keys)).await.unwrap();
        assert_eq!(
            send(&store, 2, publish(2, BOB, &[101]))
                .await
                .unwrap()
                .published,
            0
        );
        let mut mixed = claim();
        mixed.publish.push(bytes([10; 32]));
        assert!(send(&store, 1, mixed).await.is_err());
        for people in [
            vec![ANN],
            vec![ANN, BOB, BOB],
            vec![BOB, [3; 32]],
            vec![ANN, BOB, [3; 32]],
        ] {
            let mut invalid = claim();
            invalid.claim = people.into_iter().map(bytes).collect();
            assert!(send(&store, 1, invalid).await.is_err());
        }
        assert_eq!(
            store.linked_device(&device(2)).await.unwrap().unwrap().1,
            pb::MAX_PREKEYS
        );
        let rate = ("keyrate", PER_MINUTE);
        for i in 0..PER_MINUTE {
            admit(&store, rate, ANN, &device(1), &[i; 32], 0)
                .await
                .unwrap();
        }
        assert!(
            admit(&store, rate, ANN, &device(1), &[99; 32], 0)
                .await
                .is_err()
        );
        admit(&store, rate, ANN, &device(1), &[99; 32], 60_000)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn one_per_available_device_including_own_other_devices() {
        let store = fixture().await;
        for (seed, account) in [(1, ANN), (2, BOB), (3, ANN), (4, BOB)] {
            store
                .link_device(&account, &device(seed), "Linked")
                .await
                .unwrap();
            send(&store, seed, publish(seed, account, &[seed + 10]))
                .await
                .unwrap();
        }
        let answer = send(&store, 1, claim()).await.unwrap();
        assert_eq!(answer.people[0].keys.len(), 1);
        assert_eq!(answer.people[0].keys[0].device, bytes(device(3)));
        assert_eq!(answer.people[1].keys.len(), 2);
        assert_eq!(store.linked_device(&device(1)).await.unwrap().unwrap().1, 1);
    }
}
