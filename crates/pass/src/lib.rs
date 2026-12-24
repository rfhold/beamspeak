//! Passes: how a central service tells servers which users to let in.
//!
//! The service signs one with its [`Issuer`] key, and any server that knows
//! the public half can [`check`] it without asking the service. A pass is
//! useless without the user's own key, and cannot be taken back, so give it
//! only a few minutes and ban users by not renewing it.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamspeak_protocol as pb;
use beamspeak_protocol::Message;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// The central service's key.
pub struct Issuer(SigningKey);

impl Issuer {
    /// `seed` is the secret: 32 random bytes.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    /// What servers need to know.
    pub fn public_key(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    /// Lets a user into the servers at these URLs. Invalid URLs are left out.
    pub fn issue(&self, user: [u8; 32], urls: &[&str], expires: SystemTime) -> Vec<u8> {
        let since = expires.duration_since(UNIX_EPOCH).unwrap_or_default();
        let pass = pb::Pass {
            public_key: user.to_vec().into(),
            servers: urls.iter().filter_map(|url| pb::address(url)).collect(),
            expires_ms: since.as_millis() as u64,
        };
        let pass = pass.encode_to_vec();
        let signature = self.0.sign(&pb::pass_payload(&pass)).to_bytes();
        let signed = pb::SignedPass {
            pass: pass.into(),
            signature: signature.to_vec().into(),
        };
        signed.encode_to_vec()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    Malformed,
    UnknownIssuer,
    OtherUser,
    OtherServer,
    Expired,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "the pass is damaged",
            Self::UnknownIssuer => "the pass is not from anyone this server trusts",
            Self::OtherUser => "the pass belongs to someone else",
            Self::OtherServer => "the pass is for another server",
            Self::Expired => "the pass has expired",
        })
    }
}

impl std::error::Error for Problem {}

/// Whether `pass` lets `user` into the server at `address`, and until when.
/// The user must have proven separately that they hold their key.
pub fn check(
    pass: &[u8],
    issuers: &[VerifyingKey],
    user: &[u8; 32],
    address: &str,
    now: SystemTime,
) -> Result<SystemTime, Problem> {
    let signed = pb::SignedPass::decode(pass).map_err(|_| Problem::Malformed)?;
    let signature = Signature::from_slice(&signed.signature).map_err(|_| Problem::Malformed)?;
    let payload = pb::pass_payload(&signed.pass);
    let vouches = |issuer: &VerifyingKey| issuer.verify_strict(&payload, &signature).is_ok();
    if !issuers.iter().any(vouches) {
        return Err(Problem::UnknownIssuer);
    }
    let pass = pb::Pass::decode(signed.pass).map_err(|_| Problem::Malformed)?;
    let expires = UNIX_EPOCH.checked_add(Duration::from_millis(pass.expires_ms));
    let expires = expires.ok_or(Problem::Malformed)?;
    if pass.public_key != user[..] {
        Err(Problem::OtherUser)
    } else if !pass.servers.iter().any(|server| server == address) {
        Err(Problem::OtherServer)
    } else if expires <= now {
        Err(Problem::Expired)
    } else {
        Ok(expires)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: [u8; 32] = [1; 32];
    const HERE: &str = "world1.example:443";

    #[test]
    fn a_pass_works_only_as_issued() {
        let issuer = Issuer::from_seed([5; 32]);
        let trusted = [Issuer::from_seed([6; 32]).public_key(), issuer.public_key()];
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let expires = now + Duration::from_secs(60);
        let pass = issuer.issue(USER, &["wss://World1.example/"], expires);

        let check = |pass: &[u8], user, address, now| check(pass, &trusted, user, address, now);
        assert_eq!(check(&pass, &USER, HERE, now), Ok(expires));
        let expired = check(&pass, &USER, HERE, expires);
        assert_eq!(expired, Err(Problem::Expired));
        let stolen = check(&pass, &[2; 32], HERE, now);
        assert_eq!(stolen, Err(Problem::OtherUser));
        let elsewhere = check(&pass, &USER, "world2.example:443", now);
        assert_eq!(elsewhere, Err(Problem::OtherServer));

        let forged = Issuer::from_seed([7; 32]).issue(USER, &["wss://world1.example"], expires);
        let forged = check(&forged, &USER, HERE, now);
        assert_eq!(forged, Err(Problem::UnknownIssuer));
        assert_eq!(check(b"junk", &USER, HERE, now), Err(Problem::Malformed));
        assert_eq!(check(b"", &USER, HERE, now), Err(Problem::Malformed));
    }

    #[test]
    fn no_byte_of_a_pass_can_be_changed() {
        let issuer = Issuer::from_seed([5; 32]);
        let expires = UNIX_EPOCH + Duration::from_secs(60);
        let pass = issuer.issue(USER, &["wss://world1.example"], expires);
        let trusted = [issuer.public_key()];
        for index in 0..pass.len() {
            let mut changed = pass.clone();
            changed[index] ^= 1;
            let result = check(&changed, &trusted, &USER, HERE, UNIX_EPOCH);
            assert!(result.is_err(), "byte {index}");
        }
    }
}
