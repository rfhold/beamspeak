//! Which private conversations people from different accounts may use now. The
//! account service vouches that they accept each other, for a few minutes.

use std::collections::HashMap;
use std::sync::Mutex;

use beamspeak_protocol as pb;
use beamspeak_protocol::Message;
use ed25519_dalek::VerifyingKey;

use crate::access::User;
use crate::people::Principal;

/// Longer than a consent lasts.
const MEMORY_MS: u64 = 10 * 60 * 1000;

#[derive(Default)]
pub struct Consents(Mutex<Known>);

#[derive(Default)]
struct Known {
    /// By scope.
    given: HashMap<String, Given>,
    /// When someone stopped to accept someone else.
    ended: HashMap<[User; 2], u64>,
}

struct Given {
    accounts: Vec<User>,
    expires_ms: u64,
}

/// Those in a conversation, in order.
pub fn accounts(people: &[Principal]) -> Vec<User> {
    let mut accounts: Vec<_> = people.iter().map(|it| it.user).collect();
    accounts.sort();
    accounts.dedup();
    accounts
}

fn pair(a: &User, b: &User) -> [User; 2] {
    [*a.min(b), *a.max(b)]
}

/// What one of the issuers says, if it still holds at one of these addresses.
pub fn open(
    sealed: &[u8],
    issuers: &[VerifyingKey],
    is_here: impl Fn(&str) -> bool,
    now_ms: u64,
) -> Option<pb::Consent> {
    let consent = beamspeak_pass::open(pb::CONSENT, sealed, issuers)?;
    let consent = pb::Consent::decode(consent).ok()?;
    (is_here(&consent.server) && consent.expires_ms > now_ms).then_some(consent)
}

impl Consents {
    /// Whether the consent is for exactly these accounts, and nobody has ended
    /// it since.
    pub fn give(&self, scope: &str, accounts: &[User], consent: &pb::Consent, now_ms: u64) -> bool {
        let named = consent.accounts.iter().map(|it| &it[..]);
        if !named.eq(accounts.iter().map(|it| &it[..])) {
            return false;
        }
        let mut known = self.0.lock().unwrap();
        known.given.retain(|_, it| it.expires_ms > now_ms);
        known.ended.retain(|_, it| *it + MEMORY_MS > now_ms);
        let mut ended = known.ended.iter();
        let is_over = ended.any(|(pair, at)| {
            *at >= consent.issued_ms && pair.iter().all(|it| accounts.contains(it))
        });
        if !is_over {
            let given = Given {
                accounts: accounts.to_vec(),
                expires_ms: consent.expires_ms,
            };
            known.given.insert(scope.into(), given);
        }
        !is_over
    }

    pub fn has(&self, scope: &str, now_ms: u64) -> bool {
        let known = self.0.lock().unwrap();
        let given = known.given.get(scope);
        given.is_some_and(|it| it.expires_ms > now_ms)
    }

    pub fn end(&self, a: &User, b: &User, now_ms: u64) {
        let mut known = self.0.lock().unwrap();
        known.ended.insert(pair(a, b), now_ms);
        let has_both = |it: &Given| it.accounts.contains(a) && it.accounts.contains(b);
        known.given.retain(|_, it| !has_both(it));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamspeak_pass::Issuer;

    #[test]
    fn consent_is_for_one_server_and_exact_accounts_until_it_ends() {
        let issuer = Issuer::from_seed([5; 32]);
        let (ann, bob, eve) = ([1; 32], [2; 32], [3; 32]);
        let make = |accounts: &[User], issued_ms| pb::Consent {
            accounts: accounts.iter().map(|it| it.to_vec().into()).collect(),
            server: "here:1".into(),
            issued_ms,
            expires_ms: issued_ms + 100,
        };
        let sealed = issuer.seal(pb::CONSENT, &make(&[ann, bob], 10).encode_to_vec());
        let trusted = [issuer.public_key()];
        let here = |it: &str| it == "here:1";
        let consent = open(&sealed, &trusted, here, 20).unwrap();
        assert!(open(&sealed, &trusted, |it| it == "there:1", 20).is_none());
        assert!(open(&sealed, &trusted, here, 110).is_none());
        assert!(open(&sealed, &[], here, 20).is_none());
        let token = issuer.seal("agent", &sealed[64..]);
        assert!(open(&token, &trusted, here, 20).is_none());

        let consents = Consents::default();
        assert!(!consents.give("x", &[ann, bob, eve], &consent, 20));
        assert!(!consents.give("x", &[ann], &consent, 20));
        assert!(consents.give("x", &[ann, bob], &consent, 20));
        assert!(consents.has("x", 109) && !consents.has("x", 110));
        assert!(!consents.has("y", 20), "each conversation needs its own");

        consents.end(&bob, &ann, 30);
        assert!(!consents.has("x", 31));
        assert!(!consents.give("x", &[ann, bob], &consent, 31));
        let group = make(&[ann, bob, eve], 30);
        assert!(!consents.give("z", &[ann, bob, eve], &group, 31));
        assert!(consents.give("z", &[ann, eve], &make(&[ann, eve], 30), 31));
        assert!(consents.give("x", &[ann, bob], &make(&[ann, bob], 31), 32));
    }
}
