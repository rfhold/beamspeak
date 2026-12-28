//! Device authentication, one-use public keys and the local archive.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use beamspeak_protocol::{self as pb, Message};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305};
use ed25519_dalek::{Signature, VerifyingKey};
use hkdf::Hkdf;
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256 as Curve;
use hpke::{Deserializable, Kem, OpModeR, OpModeS, Serializable};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{Grant, Identity, hex};

/// Only encrypted records ever cross this interface. Record names are hashes.
pub trait Archive: Send + Sync {
    fn read(&self, name: &str) -> Option<Vec<u8>>;
    fn write(&self, name: &str, data: &[u8]) -> bool;
    fn remove(&self, name: &str);
    fn prune(&self, _now_ms: u64) {}
}

pub fn expired(record: &[u8], now_ms: u64) -> bool {
    record
        .first_chunk::<8>()
        .is_some_and(|time| u64::from_be_bytes(*time) <= now_ms)
}

#[derive(Default)]
pub(crate) struct Memory(Mutex<HashMap<String, Vec<u8>>>);

impl Archive for Memory {
    fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.0.lock().ok()?.get(name).cloned()
    }

    fn write(&self, name: &str, data: &[u8]) -> bool {
        let Ok(mut records) = self.0.lock() else {
            return false;
        };
        records.insert(name.into(), data.to_vec());
        true
    }

    fn remove(&self, name: &str) {
        if let Ok(mut records) = self.0.lock() {
            records.remove(name);
        }
    }

    fn prune(&self, now_ms: u64) {
        if let Ok(mut records) = self.0.lock() {
            records.retain(|_, record| !expired(record, now_ms));
        }
    }
}

pub(crate) fn now() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

pub(crate) fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes)
}

/// Each field is length-delimited, including the purpose and server address.
pub(crate) fn context(fields: &[&[u8]]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for field in fields {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field);
    }
    digest.finalize().into()
}

pub(crate) fn authentic(device: &[u8], data: &[u8], signature: &[u8]) -> Option<()> {
    let key = VerifyingKey::from_bytes(device.try_into().ok()?).ok()?;
    key.verify_strict(data, &Signature::from_slice(signature).ok()?)
        .ok()
}

impl Grant {
    pub(crate) fn holder(
        &self,
        address: &str,
        device: &[u8],
        pass: &[u8],
        time: u64,
    ) -> Option<beamspeak_pass::Holder> {
        let issuer = VerifyingKey::from_bytes(&self.issuer).ok()?;
        let instant = UNIX_EPOCH.checked_add(Duration::from_millis(time))?;
        beamspeak_pass::check(pass, &[issuer], device.try_into().ok()?, address, instant).ok()
    }
}

impl Identity {
    fn pool(&self, issuer: &[u8]) -> [u8; 32] {
        context(&[b"beamspeak-prekey-pool-v1", issuer, &self.public_key()])
    }

    /// Keep enough public keys available for conversations begun while offline.
    pub fn refill(&self, grant: &Grant) -> Result<Option<Vec<u8>>, String> {
        // A reinstall can keep the Keychain credential but lose the entire archive.
        let replace = grant.prekeys != 0 && self.load(&self.pool(&grant.issuer)).is_none();
        if !replace && grant.prekeys >= pb::MAX_PREKEYS * 3 / 4 {
            return Ok(None);
        }
        let signed = pb::SignedPass::decode(grant.pass.as_slice()).map_err(|_| "invalid pass")?;
        let pass = pb::Pass::decode(signed.pass).map_err(|_| "invalid pass")?;
        let server = pass.servers.first().ok_or("no servers in pass")?;
        let holder = grant
            .holder(server, &self.public_key(), &grant.pass, now())
            .ok_or("invalid account pass")?;
        if holder.name.is_none() {
            return Ok(None);
        }
        let request = self
            .key_request(grant, &holder.user, &[], replace)
            .ok_or("cannot save device keys")?;
        Ok(Some(request.encode_to_vec()))
    }

    /// Only discard unused keys once the service confirms which it accepted.
    pub fn refilled(&self, request: &[u8], answer: &[u8]) -> Result<(), String> {
        let request = pb::KeyRequest::decode(request).map_err(|_| "invalid key request")?;
        let answer = pb::KeyAnswer::decode(answer).map_err(|_| "invalid key reply")?;
        let issuer: &[u8; 32] = request
            .issuer
            .as_ref()
            .try_into()
            .map_err(|_| "invalid issuer")?;
        let unused = request
            .publish
            .get(answer.published as usize..)
            .ok_or("invalid key count")?;
        for public in unused.iter().chain(&answer.unused) {
            self.archive.remove(&hex(&prekey(issuer, public)));
        }
        let pool = self.pool(issuer);
        if self.load(&pool).is_none() {
            self.save(&pool, b"ready", u64::MAX)
                .ok_or("cannot save device keys")?;
        }
        Ok(())
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        let mut key = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(None, &*self.archive_key)
            .expand(b"beamspeak-archive-v1", &mut *key)
            .expect("32 bytes");
        XChaCha20Poly1305::new((&*key).into())
    }

    pub(crate) fn save(&self, name: &[u8; 32], secret: &[u8], expires: u64) -> Option<()> {
        let temporary = expires == 0;
        let end = if temporary { now() + 600_000 } else { expires }.to_be_bytes();
        let nonce = random::<24>()?;
        let aad = context(&[name, &end]);
        let payload = Payload {
            msg: secret,
            aad: &aad,
        };
        let encrypted = self.cipher().encrypt((&nonce).into(), payload).ok()?;
        let record = [end.as_slice(), nonce.as_slice(), &encrypted].concat();
        let slot = hex(name);
        // Concurrent clients may receive the same session on the same device.
        if temporary {
            self.transient.prune(now());
            self.transient.write(&slot, &record);
        } else {
            self.archive.write(&slot, &record);
        }
        (self.load(name)?.as_slice() == secret).then_some(())
    }

    pub(crate) fn load(&self, name: &[u8; 32]) -> Option<Zeroizing<Vec<u8>>> {
        let slot = hex(name);
        let record = self
            .transient
            .read(&slot)
            .or_else(|| self.archive.read(&slot))?;
        if expired(&record, now()) {
            return None;
        }
        let (end, rest) = record.split_first_chunk::<8>()?;
        let (nonce, msg) = rest.split_first_chunk::<24>()?;
        let aad = context(&[name, end]);
        let payload = Payload { msg, aad: &aad };
        self.cipher()
            .decrypt(nonce.into(), payload)
            .ok()
            .map(Zeroizing::new)
    }

    pub(crate) fn request(
        &self,
        grant: &Grant,
        account: &[u8; 32],
        claim: &[[u8; 32]],
    ) -> Option<pb::KeyRequest> {
        self.key_request(grant, account, claim, false)
    }

    /// Asks the account service about contacts. With the name of the request.
    pub(crate) fn contact_request(
        &self,
        grant: &Grant,
        account: &[u8; 32],
        action: Option<pb::contact_request::Action>,
    ) -> Option<([u8; 32], Vec<u8>)> {
        let nonce = random::<32>()?;
        let mut request = pb::ContactRequest {
            device: self.public_key().to_vec().into(),
            account: account.to_vec().into(),
            issuer: grant.issuer.to_vec().into(),
            time_ms: now(),
            nonce: nonce.to_vec().into(),
            signature: Default::default(),
            action,
        };
        request.signature = self
            .signature(&pb::contact_request_payload(&request))
            .into();
        Some((nonce, request.encode_to_vec()))
    }

    fn key_request(
        &self,
        grant: &Grant,
        account: &[u8; 32],
        claim: &[[u8; 32]],
        replace: bool,
    ) -> Option<pb::KeyRequest> {
        let mut request = pb::KeyRequest {
            device: self.public_key().to_vec().into(),
            account: account.to_vec().into(),
            issuer: grant.issuer.to_vec().into(),
            time_ms: now(),
            nonce: random::<32>()?.to_vec().into(),
            claim: claim.iter().map(|it| it.to_vec().into()).collect(),
            replace,
            ..Default::default()
        };
        if claim.is_empty() {
            let available = if replace { 0 } else { grant.prekeys };
            for _ in available..pb::MAX_PREKEYS {
                let (secret, public) = pair();
                let slot = prekey(&grant.issuer, &public);
                // Until first read we cannot know whether the message is kept forever.
                self.save(&slot, &*secret, u64::MAX)?;
                request.publish.push(public.to_vec().into());
            }
        }
        request.signature = self.signature(&pb::key_request_payload(&request)).into();
        Some(request)
    }
}

pub(crate) fn prekey(issuer: &[u8], public: &[u8]) -> [u8; 32] {
    context(&[b"beamspeak-prekey-v1", issuer, public])
}

pub(crate) fn pair() -> (Zeroizing<[u8; 32]>, [u8; 32]) {
    let (secret, public) = Curve::gen_keypair();
    (
        Zeroizing::new(secret.to_bytes().into()),
        public.to_bytes().into(),
    )
}

pub(crate) fn wrap(public: &[u8], info: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let key = <Curve as Kem>::PublicKey::from_bytes(public).ok()?;
    let (enc, ciphertext) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Curve>(
        &OpModeS::Base,
        &key,
        info,
        data,
        &[],
    )
    .ok()?;
    Some([enc.to_bytes().as_slice(), &ciphertext].concat())
}

pub(crate) fn unwrap(secret: &[u8], info: &[u8], data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let secret = <Curve as Kem>::PrivateKey::from_bytes(secret).ok()?;
    let (enc, ciphertext) = data.split_first_chunk::<32>()?;
    let enc = <Curve as Kem>::EncappedKey::from_bytes(enc).ok()?;
    hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Curve>(
        &OpModeR::Base,
        &secret,
        &enc,
        info,
        ciphertext,
        &[],
    )
    .ok()
    .map(Zeroizing::new)
}
