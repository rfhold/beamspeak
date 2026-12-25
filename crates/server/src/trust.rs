use std::collections::HashSet;
use std::time::SystemTime;

use anyhow::{Context, Result};
use beamspeak_pass::Problem;
use ed25519_dalek::VerifyingKey;

use crate::connection::{Refusal, refuse};

/// Whose keys may log in.
#[derive(Debug, Clone, Default)]
pub enum Trust {
    #[default]
    Anyone,
    Only {
        keys: HashSet<[u8; 32]>,
        /// Services whose passes let in anyone else.
        issuers: Vec<VerifyingKey>,
    },
}

/// Whoever may log in.
pub(crate) struct Admitted {
    pub user: [u8; 32],
    /// That of their account, for which the issuer of their pass vouches.
    pub name: Option<String>,
    /// When their pass does.
    pub expires: Option<SystemTime>,
}

impl Trust {
    /// Who holds this key, if they may use this server, known to them as
    /// `address`. And until when, if their pass limits that.
    pub(crate) fn admit(
        &self,
        key: &[u8; 32],
        address: &str,
        pass: &[u8],
    ) -> Result<Admitted, Refusal> {
        let by_key = Admitted {
            user: *key,
            name: None,
            expires: None,
        };
        let issuers = match self {
            Self::Anyone => return Ok(by_key),
            Self::Only { keys, .. } if keys.contains(key) => return Ok(by_key),
            Self::Only { issuers, .. } => issuers,
        };
        if issuers.is_empty() {
            return refuse("untrusted_key", "this server does not know your key");
        }
        if pass.is_empty() {
            return refuse("pass_required", "this server needs a pass");
        }
        match beamspeak_pass::check(pass, issuers, key, address, SystemTime::now()) {
            Ok(holder) => Ok(Admitted {
                user: holder.user,
                name: holder.name,
                expires: Some(holder.expires),
            }),
            Err(Problem::Expired) => refuse("pass_expired", Problem::Expired.to_string()),
            Err(problem) => refuse("invalid_pass", problem.to_string()),
        }
    }

    /// Reads one hexadecimal public key per line. `#` starts a comment.
    pub fn parse_keys(text: &str) -> Result<HashSet<[u8; 32]>> {
        let mut keys = HashSet::new();
        for (index, line) in text.lines().enumerate() {
            let key = line.split('#').next().unwrap_or_default().trim();
            if !key.is_empty() {
                let problem = || format!("line {}: expected 64 hex digits", index + 1);
                keys.insert(parse_key(key).with_context(problem)?);
            }
        }
        Ok(keys)
    }

    /// Reads a key, or the id of an account, which need not be a valid key.
    pub fn parse_user(text: &str) -> Result<[u8; 32]> {
        parse_key(text).context("expected 64 hex digits")
    }

    pub fn parse_issuer(text: &str) -> Result<VerifyingKey> {
        let key = parse_key(text).context("expected 64 hex digits")?;
        Ok(VerifyingKey::from_bytes(&key)?)
    }
}

pub(crate) fn parse_key(text: &str) -> Option<[u8; 32]> {
    let digits: Option<Vec<u32>> = text.chars().map(|c| c.to_digit(16)).collect();
    let digits: [u32; 64] = digits?.try_into().ok()?;
    let (pairs, _) = digits.as_chunks::<2>();
    let bytes: Vec<u8> = pairs.iter().map(|[a, b]| (a * 16 + b) as u8).collect();
    bytes.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_may_have_comments() {
        let list = format!("# team\n{}  # alice\n\n", "aB".repeat(32));
        let keys = Trust::parse_keys(&list).unwrap();
        assert_eq!(keys, HashSet::from([[0xab; 32]]));
    }

    #[test]
    fn accounts_are_users_but_not_issuers() {
        let id = format!("02{}", "00".repeat(31));
        assert!(Trust::parse_issuer(&id).is_err());
        assert_eq!(Trust::parse_user(&id).unwrap()[0], 2);
    }

    #[test]
    fn mistakes_are_errors() {
        for text in ["nothex", "ab", &"a".repeat(63), &"+a".repeat(32)] {
            assert!(Trust::parse_keys(text).is_err(), "{text}");
        }
    }
}
