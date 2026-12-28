//! Who accepts whom as a contact. Two accounts are contacts if each accepts the
//! other. Nobody learns of being declined or blocked.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use axum::{Json, http::StatusCode};
use beamspeak_protocol::contact_request::Action;
use beamspeak_protocol::{self as pb, Contact, ContactAnswer, ContactRequest, Message};
use beamspeak_store::ABSENT;
use qrcode::{QrCode, render::svg};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::keys::{Signed, now_ms};
use crate::store::{Record, contact_key};
use crate::{Answer, Failure, Service, Session, Shared, Store, bad, cors, hex, parse_hex, random};

type Id = [u8; 32];

const MAX_CONTACTS: usize = 500;
const MAX_REQUESTS: usize = 200;
const MAX_BLOCKED: usize = 2000;
/// Within a day.
const MAX_ASKS: usize = 20;
const MAX_TOGETHER: usize = 10;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long someone who was declined cannot ask again.
const DECLINED_MS: u64 = 30 * DAY_MS;
/// How long a consent lasts.
const CONSENT_MS: u64 = 3 * 60 * 1000;
/// Clients get a pass every five minutes.
const ONLINE: Duration = Duration::from_secs(6 * 60);
const PER_MINUTE: u8 = 120;

/// A part of an account. Times are Unix time in milliseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Contacts {
    /// Whom this account accepts, whether or not they do the same.
    pub accepts: BTreeSet<Id>,
    /// Who asked this account and waits for an answer.
    requests: Vec<(Id, u64)>,
    declined: Vec<(Id, u64)>,
    blocked: BTreeSet<Id>,
    /// When this account asked someone.
    asks: Vec<u64>,
    /// In the link with which others can ask. Empty for none.
    pub code: String,
    shares_status: bool,
}

impl Contacts {
    /// Forgets what is between this account and another, other than a block.
    fn forget(&mut self, other: &Id) {
        self.accepts.remove(other);
        self.requests.retain(|(id, _)| id != other);
        self.declined.retain(|(id, _)| id != other);
    }

    /// Everyone who may know of this account.
    pub fn others(&self) -> BTreeSet<Id> {
        let requests = self.requests.iter().map(|(id, _)| *id);
        self.accepts.iter().copied().chain(requests).collect()
    }
}

/// When accounts were last online. Only in memory.
#[derive(Default)]
pub(crate) struct Seen(HashMap<Id, Instant>);

impl Seen {
    pub fn note(&mut self, account: Id) {
        self.0.retain(|_, at| at.elapsed() < ONLINE);
        self.0.insert(account, Instant::now());
    }

    fn is_online(&self, account: &Id) -> bool {
        self.0.get(account).is_some_and(|at| at.elapsed() < ONLINE)
    }
}

fn is_usable(record: &Record) -> bool {
    record.named && !record.blocked
}

/// Whether every two of these accept each other.
pub(crate) fn are_contacts(people: &[(Id, Record)]) -> bool {
    people.iter().all(|(id, record)| {
        let mut others = people.iter().filter(|(other, _)| other != id);
        is_usable(record) && others.all(|(other, _)| record.contacts.accepts.contains(other))
    })
}

impl Store {
    async fn change_contacts<T>(
        &self,
        id: &Id,
        change: impl Fn(&mut Contacts) -> Option<T>,
    ) -> Result<Option<T>> {
        self.change(id, |record| change(&mut record.contacts)).await
    }

    /// Asks someone to be a contact, or accepts what they asked. Asking again
    /// completes what failed halfway.
    async fn ask(&self, me: &Id, other: &Id, now: u64) -> Result<(), Failure> {
        let found = self.load(other).await?;
        if me == other || !found.is_some_and(|(it, _)| is_usable(&it)) {
            return Err(bad("you cannot ask them"));
        }
        let asked = self.change_contacts(me, |mine| {
            if mine.blocked.contains(other) {
                return Some(Err("you blocked them, so unblock them first"));
            }
            if !mine.accepts.contains(other) {
                if mine.accepts.len() >= MAX_CONTACTS {
                    return Some(Err("you have too many contacts"));
                }
                mine.asks.retain(|at| at + DAY_MS > now);
                let is_answer = mine.requests.iter().any(|(id, _)| id == other);
                if !is_answer {
                    if mine.asks.len() >= MAX_ASKS {
                        return Some(Err("you asked too many people today"));
                    }
                    mine.asks.push(now);
                }
            }
            mine.forget(other);
            mine.accepts.insert(*other);
            Some(Ok(()))
        });
        asked.await?.context("no account")?.map_err(bad)?;
        self.change_contacts(other, |theirs| {
            theirs.declined.retain(|(_, at)| at + DECLINED_MS > now);
            let mut known = theirs.requests.iter().chain(&theirs.declined);
            let ignores = known.any(|(id, _)| id == me)
                || theirs.accepts.contains(me)
                || theirs.blocked.contains(me)
                || theirs.requests.len() >= MAX_REQUESTS;
            // Says nothing about it to whoever asks.
            (!ignores).then(|| theirs.requests.push((*me, now)))
        })
        .await?;
        Ok(())
    }

    async fn decline(&self, me: &Id, other: &Id, now: u64) -> Result<()> {
        self.change_contacts(me, |mine| {
            let index = mine.requests.iter().position(|(id, _)| id == other)?;
            mine.requests.remove(index);
            mine.declined.retain(|(_, at)| at + DECLINED_MS > now);
            mine.declined.push((*other, now));
            Some(())
        })
        .await?;
        Ok(())
    }

    /// Ends it for both, so that either has to ask again. Whoever still waits for
    /// an answer goes on waiting.
    pub(crate) async fn end_contact(
        &self,
        me: &Id,
        other: &Id,
        block: bool,
    ) -> Result<(), Failure> {
        let ended = self.change_contacts(me, |mine| {
            if block {
                if mine.blocked.len() >= MAX_BLOCKED {
                    return Some(Err("you blocked too many people"));
                }
                mine.blocked.insert(*other);
            }
            let accepted = mine.accepts.contains(other);
            mine.forget(other);
            Some(Ok(accepted))
        });
        let accepted = ended.await?.context("no account")?.map_err(bad)?;
        self.leave_contact(me, other, accepted).await?;
        Ok(())
    }

    /// Has someone else forget what this account asked, and if `both`, also what
    /// they did.
    pub(crate) async fn leave_contact(&self, me: &Id, other: &Id, both: bool) -> Result<()> {
        self.change_contacts(other, |theirs| {
            // They would otherwise learn whether they were declined.
            let is_known = theirs.others().contains(me);
            is_known.then(|| {
                if both {
                    theirs.accepts.remove(me);
                }
                theirs.requests.retain(|(id, _)| id != me);
            })
        })
        .await?;
        Ok(())
    }

    /// Makes the link with which others can ask, and ends any earlier one.
    async fn set_contact_link(&self, me: &Id, on: bool) -> Result<String> {
        let code = if on {
            hex(&random()?[..16])
        } else {
            String::new()
        };
        if on {
            let (key, id) = (contact_key(&code)?, hex(me));
            let led = self.values().put(&key, id.as_bytes(), ABSENT, None).await?;
            led.context("no code")?;
        }
        let old = self.change_contacts(me, |mine| {
            Some(std::mem::replace(&mut mine.code, code.clone()))
        });
        let old = old.await?.context("no account")?;
        if let Ok(key) = contact_key(&old) {
            self.unlead(&key, me).await?;
        }
        Ok(code)
    }

    /// Whose link this is.
    async fn contact_link(&self, code: &str) -> Result<(Id, Record), Failure> {
        let found = match contact_key(code) {
            Ok(key) => self.follow(&key).await?,
            Err(_) => None,
        };
        let found = found.filter(|(_, it)| it.contacts.code == code && is_usable(it));
        found.ok_or_else(|| bad("this contact link does not work any more"))
    }

    async fn list_contacts(
        &self,
        me: &Id,
        is_online: impl Fn(&Id) -> bool,
    ) -> Result<ContactAnswer> {
        let (record, _) = self.load(me).await?.context("no account")?;
        let mine = record.contacts;
        let mut answer = ContactAnswer {
            link: mine.code.clone(),
            shares_status: mine.shares_status,
            ..Default::default()
        };
        let mut gone = Vec::new();
        for id in mine.others().union(&mine.blocked) {
            let Some((record, _)) = self.load(id).await? else {
                gone.push(*id);
                continue;
            };
            let theirs = &record.contacts;
            let accepted = is_usable(&record) && theirs.accepts.contains(me);
            let contact = |online| Contact {
                account: id.to_vec().into(),
                handle: record.name.clone(),
                online,
            };
            if mine.blocked.contains(id) {
                answer.blocked.push(contact(false));
            } else if !mine.accepts.contains(id) {
                answer.asking.push(contact(false));
            } else if accepted {
                let online = theirs.shares_status && is_online(id);
                answer.contacts.push(contact(online));
            } else {
                answer.asked.push(contact(false));
            }
        }
        if !gone.is_empty() {
            self.change_contacts(me, |mine| {
                for id in &gone {
                    mine.forget(id);
                    mine.blocked.remove(id);
                }
                Some(())
            })
            .await?;
        }
        Ok(answer)
    }
}

fn parse_id(bytes: &[u8]) -> Result<Id, Failure> {
    bytes.try_into().map_err(|_| bad("that is not an account"))
}

/// For devices, which sign what they want.
pub(super) async fn request(State(service): Shared, body: Bytes) -> Response {
    let answer = exchange(&service, &body).await;
    cors(answer.map(|it| Json(json!({ "answer": hex(&it.encode_to_vec()) }))))
}

async fn verify(service: &Service, body: &[u8]) -> Result<(Id, Option<Action>, u64)> {
    anyhow::ensure!(body.len() <= 8192);
    let bytes = parse_hex(std::str::from_utf8(body)?).context("expected hex")?;
    let request = ContactRequest::decode(bytes.as_slice())?;
    let signed = Signed {
        device: &request.device,
        account: &request.account,
        issuer: &request.issuer,
        time_ms: request.time_ms,
        nonce: &request.nonce,
        signature: &request.signature,
        payload: pb::contact_request_payload(&request),
    };
    let now = now_ms()?;
    let issuer = service.issuer.public_key().to_bytes();
    let (account, _, _) = signed.check(&service.store, issuer, now).await?;
    let (device, nonce) = (&request.device, &request.nonce);
    crate::keys::admit(
        &service.store,
        ("contactrate", PER_MINUTE),
        account,
        device,
        nonce,
        now,
    )
    .await?;
    Ok((account, request.action, now))
}

async fn exchange(service: &Service, body: &[u8]) -> Result<ContactAnswer, Failure> {
    let (me, action, now) = verify(service, body)
        .await
        .map_err(|_| bad("could not check who asks. Is the clock of this device right?"))?;
    let store = &service.store;
    let (mut owner, mut consent) = (None, Bytes::new());
    match action {
        None => {}
        Some(Action::Ask(it)) => store.ask(&me, &parse_id(&it)?, now).await?,
        Some(Action::AskLink(code)) => {
            let (other, _) = store.contact_link(&code).await?;
            store.ask(&me, &other, now).await?;
        }
        Some(Action::Look(code)) => {
            let (id, record) = store.contact_link(&code).await?;
            owner = Some(Contact {
                account: id.to_vec().into(),
                handle: record.name,
                online: false,
            });
        }
        Some(Action::Decline(it)) => store.decline(&me, &parse_id(&it)?, now).await?,
        Some(Action::Remove(it)) => store.end_contact(&me, &parse_id(&it)?, false).await?,
        Some(Action::Block(it)) => {
            let other = parse_id(&it)?;
            if other == me {
                return Err(bad("you cannot block yourself"));
            }
            store.end_contact(&me, &other, true).await?;
        }
        Some(Action::Unblock(it)) => {
            let other = parse_id(&it)?;
            let unblock = |mine: &mut Contacts| mine.blocked.remove(&other).then_some(());
            store.change_contacts(&me, unblock).await?;
        }
        Some(Action::Link(on)) => {
            store.set_contact_link(&me, on).await?;
        }
        Some(Action::ShareStatus(on)) => {
            let share = |mine: &mut Contacts| {
                mine.shares_status = on;
                Some(())
            };
            store.change_contacts(&me, share).await?;
        }
        Some(Action::Consent(wanted)) => consent = agree(service, me, wanted, now).await?,
    }
    let is_online = |id: &Id| service.seen.lock().unwrap().is_online(id);
    let mut answer = store.list_contacts(&me, is_online).await?;
    answer.owner = owner;
    answer.consent = consent;
    Ok(answer)
}

/// Vouches that these accept each other. `now` is from before that was checked,
/// so that whatever ends later counts.
async fn agree(
    service: &Service,
    me: Id,
    wanted: pb::ConsentRequest,
    now: u64,
) -> Result<Bytes, Failure> {
    let mut accounts = BTreeSet::new();
    for id in &wanted.accounts {
        accounts.insert(parse_id(id)?);
    }
    let mut servers = service.servers.iter();
    let is_known = servers.any(|it| pb::connection_address(it).as_ref() == Some(&wanted.server));
    if !is_known || !(2..=MAX_TOGETHER).contains(&accounts.len()) || !accounts.contains(&me) {
        return Err(bad("there is no such conversation"));
    }
    let mut people = Vec::new();
    for id in accounts {
        if let Some((record, _)) = service.store.load(&id).await? {
            people.push((id, record));
        }
    }
    if people.len() < wanted.accounts.len() || !are_contacts(&people) {
        let message = "you are not all contacts of each other";
        return Err(Failure(StatusCode::FORBIDDEN, message.into()));
    }
    let consent = pb::Consent {
        accounts: people.iter().map(|(id, _)| id.to_vec().into()).collect(),
        server: wanted.server,
        issued_ms: now,
        expires_ms: now + CONSENT_MS,
    };
    let sealed = service.issuer.seal(pb::CONSENT, &consent.encode_to_vec());
    Ok(sealed.into())
}

#[derive(Deserialize)]
pub(super) struct Code {
    /// Of someone who signed in on the page. Not needed only to look.
    session: Option<String>,
    code: String,
}

/// Tells whose link someone has, and asks for them if they are signed in.
pub(super) async fn visit(State(service): Shared, Json(request): Json<Code>) -> Answer {
    let (owner, record) = service.store.contact_link(&request.code).await?;
    if let Some(session) = &request.session {
        let me = service.account(session).await?;
        if !me.named || me.blocked {
            return Err(bad("choose a name first"));
        }
        service.store.ask(&me.id, &owner, now_ms()?).await?;
    }
    Ok(Json(json!({ "name": record.name })))
}

#[derive(Deserialize)]
pub(super) struct Link {
    #[serde(flatten)]
    session: Session,
    /// Makes a new link, or ends the last one. Only shows it if missing.
    on: Option<bool>,
}

/// One's own link, also as a picture for a camera.
pub(super) async fn link(State(service): Shared, Json(request): Json<Link>) -> Answer {
    let me = service.account(&request.session.session).await?;
    let code = match request.on {
        Some(on) => service.store.set_contact_link(&me.id, on).await?,
        None => {
            let found = service.store.load(&me.id).await?;
            found.map(|(it, _)| it.contacts.code).unwrap_or_default()
        }
    };
    if code.is_empty() {
        return Ok(Json(json!({})));
    }
    let link = pb::contact_link(&service.url, &code);
    let picture = QrCode::new(&link).map_err(|err| anyhow!("cannot draw the link: {err}"))?;
    let picture = picture.render::<svg::Color>().build();
    Ok(Json(json!({ "link": link, "picture": picture })))
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signer;

    use super::*;
    use crate::keys::tests::{ANN, BOB, bytes, config, device, fixture, key};

    const EVE: Id = [3; 32];
    const CHAT: &str = "chat.example.org:443";

    async fn service() -> Service {
        let store = fixture().await;
        store.leave_contact(&BOB, &ANN, true).await.unwrap();
        store.leave_contact(&ANN, &BOB, true).await.unwrap();
        let record = Record {
            name: "Eve".into(),
            named: true,
            ..Default::default()
        };
        let path = format!("account.{}", hex(&EVE));
        let value = serde_json::to_vec(&record).unwrap();
        store.values().set(&path, &value).await.unwrap();
        store.link_device(&EVE, &device(3), "Phone").await.unwrap();
        // The fixture has them as contacts.
        store.end_contact(&ANN, &BOB, false).await.ok().unwrap();
        crate::service(config(), store).unwrap()
    }

    fn signed(seed: u8, account: Id, action: Option<Action>) -> String {
        let mut request = ContactRequest {
            device: bytes(device(seed)),
            account: bytes(account),
            issuer: bytes(device(9)),
            time_ms: now_ms().unwrap(),
            nonce: bytes(random().unwrap()),
            signature: Bytes::new(),
            action,
        };
        let signature = key(seed).sign(&pb::contact_request_payload(&request));
        request.signature = Bytes::copy_from_slice(&signature.to_bytes());
        hex(&request.encode_to_vec())
    }

    async fn send(
        service: &Service,
        seed: u8,
        action: Option<Action>,
    ) -> Result<ContactAnswer, String> {
        let body = signed(seed, [seed; 32], action);
        exchange(service, body.as_bytes()).await.map_err(|it| it.1)
    }

    fn names(people: &[Contact]) -> Vec<&str> {
        people.iter().map(|it| &*it.handle).collect()
    }

    fn consent(accounts: &[Id]) -> Option<Action> {
        Some(Action::Consent(pb::ConsentRequest {
            accounts: accounts.iter().map(|it| bytes(*it)).collect(),
            server: CHAT.into(),
        }))
    }

    #[tokio::test]
    async fn both_have_to_accept_and_either_can_end_it() {
        let service = service().await;
        let ask = |id| Some(Action::Ask(bytes(id)));
        let answer = send(&service, 1, ask(BOB)).await.unwrap();
        assert_eq!(names(&answer.asked), ["Bob"]);
        assert!(answer.contacts.is_empty());
        assert!(send(&service, 1, consent(&[ANN, BOB])).await.is_err());
        let answer = send(&service, 2, None).await.unwrap();
        assert_eq!(names(&answer.asking), ["Ann"]);

        let answer = send(&service, 2, ask(ANN)).await.unwrap();
        assert_eq!(names(&answer.contacts), ["Ann"]);
        assert!(answer.asking.is_empty() && answer.asked.is_empty());
        let sealed = send(&service, 1, consent(&[BOB, ANN]))
            .await
            .unwrap()
            .consent;
        let issuers = [service.issuer.public_key()];
        let opened = beamspeak_pass::open(pb::CONSENT, &sealed, &issuers).unwrap();
        let opened = pb::Consent::decode(opened).unwrap();
        assert_eq!(opened.accounts, [bytes(ANN), bytes(BOB)]);
        assert_eq!(opened.server, CHAT);
        assert_eq!(opened.expires_ms, opened.issued_ms + CONSENT_MS);
        for others in [&[ANN, BOB, EVE][..], &[BOB, EVE], &[ANN], &[ANN, [9; 32]]] {
            assert!(send(&service, 1, consent(others)).await.is_err());
        }

        // Accepting again is not up to one of them.
        let remove = Some(Action::Remove(bytes(ANN)));
        send(&service, 2, remove).await.unwrap();
        assert!(send(&service, 1, consent(&[ANN, BOB])).await.is_err());
        let answer = send(&service, 1, None).await.unwrap();
        assert!(answer.contacts.is_empty() && answer.asked.is_empty());
        let answer = send(&service, 2, ask(ANN)).await.unwrap();
        assert_eq!(names(&answer.asked), ["Ann"]);
        // Taken back.
        send(&service, 2, Some(Action::Remove(bytes(ANN))))
            .await
            .unwrap();
        assert!(send(&service, 1, None).await.unwrap().asking.is_empty());
    }

    #[tokio::test]
    async fn whoever_is_declined_or_blocked_does_not_learn_of_it() {
        let service = service().await;
        let ask = |id| Some(Action::Ask(bytes(id)));
        send(&service, 1, ask(BOB)).await.unwrap();
        let before = send(&service, 1, None).await.unwrap();
        let decline = Some(Action::Decline(bytes(ANN)));
        send(&service, 2, decline).await.unwrap();
        assert_eq!(send(&service, 1, None).await.unwrap(), before);
        assert_eq!(send(&service, 1, ask(BOB)).await.unwrap(), before);
        assert!(send(&service, 2, None).await.unwrap().asking.is_empty());
        for action in [Action::Block(bytes(ANN)), Action::Unblock(bytes(ANN))] {
            send(&service, 2, Some(action)).await.unwrap();
            assert_eq!(send(&service, 1, None).await.unwrap(), before);
        }
        // Bob changes his mind.
        let answer = send(&service, 2, ask(ANN)).await.unwrap();
        assert_eq!(names(&answer.contacts), ["Ann"]);

        let answer = send(&service, 2, Some(Action::Block(bytes(ANN)))).await;
        assert_eq!(names(&answer.unwrap().blocked), ["Ann"]);
        assert_eq!(send(&service, 1, ask(BOB)).await.unwrap(), before);
        assert!(send(&service, 2, None).await.unwrap().asking.is_empty());
        assert!(send(&service, 2, ask(ANN)).await.is_err());
        send(&service, 2, Some(Action::Unblock(bytes(ANN))))
            .await
            .unwrap();
        send(&service, 1, ask(BOB)).await.unwrap();
        assert_eq!(
            names(&send(&service, 2, None).await.unwrap().asking),
            ["Ann"]
        );
    }

    #[tokio::test]
    async fn links_lead_to_their_owner_until_replaced() {
        let service = service().await;
        assert_eq!(send(&service, 1, None).await.unwrap().link, "");
        let first = send(&service, 1, Some(Action::Link(true))).await.unwrap();
        let look = |code: &str| Some(Action::Look(code.into()));
        let answer = send(&service, 2, look(&first.link)).await.unwrap();
        assert_eq!(answer.owner.unwrap().handle, "Ann");
        assert!(answer.asked.is_empty(), "only looked");
        let second = send(&service, 1, Some(Action::Link(true))).await.unwrap();
        assert!(send(&service, 2, look(&first.link)).await.is_err());
        let follow = Some(Action::AskLink(second.link.clone()));
        send(&service, 2, follow.clone()).await.unwrap();
        assert!(send(&service, 1, follow).await.is_err(), "her own");
        let answer = send(&service, 1, Some(Action::Link(false))).await.unwrap();
        assert_eq!((&*answer.link, names(&answer.asking)), ("", vec!["Bob"]));
        assert!(send(&service, 3, look(&second.link)).await.is_err());
        assert!(send(&service, 3, look("")).await.is_err());
        assert!(send(&service, 3, look("a.b *")).await.is_err());
        assert!(
            service
                .store
                .values()
                .keys("contact")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn status_is_shown_only_to_contacts_and_only_if_shared() {
        let service = service().await;
        let is_online = async |seed| {
            let answer = send(&service, seed, None).await.unwrap();
            let lists = [answer.contacts, answer.asking, answer.asked];
            lists.concat().iter().any(|it| it.online)
        };
        service.seen.lock().unwrap().note(ANN);
        send(&service, 1, Some(Action::ShareStatus(true)))
            .await
            .unwrap();
        send(&service, 1, Some(Action::Ask(bytes(BOB))))
            .await
            .unwrap();
        assert!(!is_online(2).await, "not a contact yet");
        send(&service, 2, Some(Action::Ask(bytes(ANN))))
            .await
            .unwrap();
        assert!(is_online(2).await);
        send(&service, 1, Some(Action::ShareStatus(false)))
            .await
            .unwrap();
        assert!(!is_online(2).await);
        service.seen.lock().unwrap().note(BOB);
        assert!(!is_online(1).await, "off by default");
    }

    #[tokio::test]
    async fn requests_are_checked_and_limited() {
        let service = service().await;
        let body = signed(1, ANN, None);
        assert!(exchange(&service, body.as_bytes()).await.is_ok());
        assert!(exchange(&service, body.as_bytes()).await.is_err(), "replay");
        for (seed, account) in [(1, BOB), (4, ANN)] {
            let body = signed(seed, account, None);
            assert!(exchange(&service, body.as_bytes()).await.is_err());
        }
        let now = now_ms().unwrap();
        let store = &service.store;
        for _ in 0..MAX_ASKS {
            store.ask(&ANN, &BOB, now).await.ok().unwrap();
            store.end_contact(&ANN, &BOB, false).await.ok().unwrap();
        }
        assert!(store.ask(&ANN, &BOB, now).await.is_err());
        assert!(store.ask(&ANN, &BOB, now + DAY_MS).await.is_ok());
        store.decline(&BOB, &ANN, now).await.unwrap();
        let waiting = async || send(&service, 2, None).await.unwrap().asking.len();
        store.ask(&ANN, &BOB, now + 2 * DAY_MS).await.ok().unwrap();
        assert_eq!(waiting().await, 0);
        let later = now + DECLINED_MS;
        store.ask(&ANN, &BOB, later).await.ok().unwrap();
        assert_eq!(waiting().await, 1);
    }

    #[tokio::test]
    async fn a_deleted_account_vanishes_from_all_lists() {
        let service = service().await;
        send(&service, 1, Some(Action::Link(true))).await.unwrap();
        send(&service, 1, Some(Action::Ask(bytes(BOB))))
            .await
            .unwrap();
        send(&service, 2, Some(Action::Ask(bytes(ANN))))
            .await
            .unwrap();
        send(&service, 3, Some(Action::Ask(bytes(ANN))))
            .await
            .unwrap();
        send(&service, 3, Some(Action::Block(bytes(ANN))))
            .await
            .unwrap();
        service.store.delete_account(&ANN).await.unwrap();
        for seed in [2, 3] {
            let answer = send(&service, seed, None).await.unwrap();
            assert_eq!(answer, ContactAnswer::default());
        }
        assert!(
            service
                .store
                .values()
                .keys("contact")
                .await
                .unwrap()
                .is_empty()
        );
        let (record, _) = service.store.load(&EVE).await.unwrap().unwrap();
        assert!(record.contacts.blocked.is_empty());
    }
}
