//! Megolm sender sessions for private conversations. The chat server holds
//! encrypted copies of a session key, one per receiving device. This lets a
//! device start with any page of history, even if the first message is gone.

use std::collections::{BTreeMap, BTreeSet};

use beamspeak_protocol::{self as pb, Message};
use sha2::{Digest, Sha256};
use vodozemac::megolm::{
    GroupSession, InboundGroupSession, MegolmMessage, SessionConfig, SessionKey,
};
use zeroize::Zeroizing;

use crate::keys::{authentic, context, now, prekey, unwrap, wrap};
use crate::{Direct, Grant, Identity, Limit, files, hex};

const CONFIG: SessionConfig = SessionConfig::version_1();
const LIFETIME: u64 = 5 * 60 * 1000;
const MESSAGES: u32 = 100;
const MAX_ENVELOPE: usize = 200 * 1024;

#[cfg(test)]
mod tests;

pub(crate) type People = BTreeMap<[u8; 32], String>;

impl Direct {
    /// Check the scope even for agents: a new agent would change its hash.
    pub(crate) fn audience(&self, scope: &str, user: &[u8; 32], handle: &str) -> Option<Audience> {
        if !(2..=10).contains(&self.participants.len()) {
            return None;
        }
        let mut keys = BTreeSet::new();
        let mut people = People::new();
        let mut agents = false;
        for (account, name) in &self.participants {
            let mut key = hex(account);
            if let Some((person, agent)) = name.split_once('/') {
                if !pb::is_name(person) || !pb::is_name(agent) {
                    return None;
                }
                key.push('-');
                key.push_str(&agent.to_ascii_lowercase());
                agents = true;
            } else {
                if !pb::is_name(name) {
                    return None;
                }
                people.insert(*account, name.clone());
            }
            if !keys.insert(key) {
                return None;
            }
        }
        let keys = keys.into_iter().collect::<Vec<_>>().join(" ");
        let expected = format!("direct/{}", hex(&Sha256::digest(keys)));
        if expected != scope || !people.get(user)?.eq_ignore_ascii_case(handle) {
            return None;
        }
        Some(if agents {
            Audience::Agents(people)
        } else {
            Audience::People(people)
        })
    }
}

pub(crate) enum Audience {
    Agents(People),
    People(People),
}

pub(crate) struct Waiting {
    pub id: [u8; 32],
    pub request: Option<Vec<u8>>,
    pub scope: String,
    pub people: People,
    pub messages: Vec<pb::Letter>,
    pub started: u64,
    pub limit: Option<Limit>,
}

pub(crate) struct Sender {
    group: GroupSession,
    envelope: pb::SealedText,
    people: People,
    expires: u64,
}

fn signed(address: &str, letter: &pb::SealedText) -> [u8; 32] {
    let mut unsigned = letter.clone();
    unsigned.signature = Default::default();
    context(&[
        b"beamspeak-letter-v1",
        address.as_bytes(),
        &unsigned.encode_to_vec(),
    ])
}

fn slot(address: &str, issuer: &[u8], letter: &pb::SealedText) -> [u8; 32] {
    context(&[
        b"beamspeak-megolm-v1",
        address.as_bytes(),
        issuer,
        letter.scope.as_bytes(),
        &letter.device,
        &letter.session,
    ])
}

impl Sender {
    pub fn start(
        identity: &Identity,
        address: &str,
        grant: &Grant,
        waiting: &Waiting,
        answer: &[u8],
    ) -> Option<Self> {
        let owners = pb::KeyAnswer::decode(answer).ok()?.people;
        let device = identity.public_key();
        let proof = grant.proof(address)?;
        let holder = grant.holder(address, &device, proof, now())?;
        if !waiting
            .people
            .get(&holder.user)?
            .eq_ignore_ascii_case(holder.name.as_deref()?)
        {
            return None;
        }
        let mut expected = waiting.people.clone();
        let group = GroupSession::new(CONFIG);
        let secret = Zeroizing::new(group.session_key().to_bytes());
        let mut envelope = pb::SealedText {
            scope: waiting.scope.clone(),
            device: device.to_vec().into(),
            session: Sha256::digest(group.session_id()).to_vec().into(),
            pass: proof.to_vec().into(),
            ..Default::default()
        };
        let name = slot(address, &grant.issuer, &envelope);
        let mut devices = BTreeSet::from([device]);
        for owner in owners {
            let account: [u8; 32] = owner.account.as_ref().try_into().ok()?;
            if !expected
                .remove(&account)?
                .eq_ignore_ascii_case(&owner.handle)
                || (account != holder.user && owner.keys.is_empty())
                || owner.keys.len() > 50
            {
                return None;
            }
            for key in owner.keys {
                if !devices.insert(key.device.as_ref().try_into().ok()?) {
                    return None;
                }
                let info = context(&[&name, &key.device, &key.key]);
                let sealed = wrap(&key.key, &info, &secret)?;
                envelope.keys.push(pb::WrappedKey {
                    device: key.device,
                    prekey: key.key,
                    sealed: sealed.into(),
                });
            }
        }
        if !expected.is_empty() || envelope.keys.is_empty() {
            return None;
        }
        let until = match waiting.limit? {
            Limit::Forever => u64::MAX,
            Limit::Seconds(seconds) => now()
                .saturating_add(seconds.saturating_mul(1000))
                .saturating_add(LIFETIME * 3),
            Limit::Nothing => 0,
        };
        envelope.archive_until_ms = until;
        identity.save(&name, &secret, until)?;
        Some(Self {
            group,
            envelope,
            people: waiting.people.clone(),
            expires: now() + LIFETIME,
        })
    }

    pub fn current(&self, scope: &str, address: &str, grant: &Grant, people: &People) -> bool {
        self.envelope.scope == scope
            && Some(self.envelope.pass.as_ref()) == grant.proof(address)
            && &self.people == people
            && now() < self.expires
            && self.group.message_index() < MESSAGES
    }

    pub fn encrypt(
        &mut self,
        identity: &Identity,
        address: &str,
        content: &pb::Letter,
    ) -> Option<pb::SealedText> {
        let mut letter = self.envelope.clone();
        letter.time_ms = now();
        let plain = match content.files.is_empty() {
            true => content.text.clone().into_bytes(),
            false => {
                letter.format = 1;
                letter.files = files::ids(&content.files);
                content.encode_to_vec()
            }
        };
        letter.message = self.group.encrypt(plain).to_bytes().into();
        let mentioned = pb::mentions(&content.text);
        letter.mentions = self
            .people
            .values()
            .filter(|name| mentioned.iter().any(|it| it.eq_ignore_ascii_case(name)))
            .cloned()
            .collect();
        letter.signature = identity.signature(&signed(address, &letter)).into();
        (letter.encoded_len() <= MAX_ENVELOPE).then_some(letter)
    }
}

pub(crate) fn open(
    identity: &Identity,
    address: &str,
    grant: &Grant,
    user: &[u8; 32],
    event: &pb::TextEvent,
) -> Option<pb::Letter> {
    let letter = event.sealed.as_ref()?;
    let scope = if event.origin.is_empty() {
        &event.scope
    } else {
        &event.origin
    };
    if !crate::is_direct(scope)
        || scope != &letter.scope
        || !event.text.is_empty()
        || !event.files.is_empty()
        || (!event.origin.is_empty() && event.scope != format!("inbox/{}", hex(user)))
        || letter.session.len() != 32
        || letter.encoded_len() > MAX_ENVELOPE
        || letter.time_ms > now().saturating_add(300_000)
        || letter.time_ms.abs_diff(event.timestamp_ms.try_into().ok()?) > 300_000
    {
        return None;
    }
    let holder = grant.holder(address, &letter.device, &letter.pass, letter.time_ms)?;
    if event.user != holder.user[..] || !holder.name?.eq_ignore_ascii_case(&event.handle) {
        return None;
    }
    authentic(&letter.device, &signed(address, letter), &letter.signature)?;
    let name = slot(address, &grant.issuer, letter);
    let mut used = None;
    let secret = if let Some(secret) = identity.load(&name) {
        secret
    } else {
        let key = letter
            .keys
            .iter()
            .find(|it| it.device == identity.public_key()[..])?;
        let one_use = prekey(&grant.issuer, &key.prekey);
        let info = context(&[&name, &key.device, &key.prekey]);
        let secret = unwrap(&identity.load(&one_use)?, &info, &key.sealed)?;
        used = Some(one_use);
        secret
    };
    let mut group = InboundGroupSession::new(&SessionKey::from_bytes(&secret).ok()?, CONFIG);
    let message = MegolmMessage::from_bytes(&letter.message).ok()?;
    if letter.session != Sha256::digest(group.session_id())[..]
        || message.message_index() >= MESSAGES
    {
        return None;
    }
    let plain = group.decrypt(&message).ok()?.plaintext;
    let content = match letter.format {
        0 => pb::Letter {
            text: String::from_utf8(plain).ok()?,
            ..Default::default()
        },
        1 => pb::Letter::decode(&plain[..]).ok()?,
        _ => return None,
    };
    // The server deletes the files that are named outside.
    if content.text.trim().is_empty() && content.files.is_empty()
        || content.text.len() > pb::MAX_TEXT_BYTES
        || letter.files != files::ids(&content.files)
    {
        return None;
    }
    if let Some(used) = used {
        // A mention may arrive first. Its inbox has a separate retention policy.
        identity.save(&name, &secret, letter.archive_until_ms)?;
        identity.archive.remove(&hex(&used));
    }
    Some(content)
}
