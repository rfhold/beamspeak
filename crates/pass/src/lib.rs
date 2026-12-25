//! Passes: how a central service tells servers which users to let in.
//!
//! The service signs one with its [`Issuer`] key, and any server that knows
//! the public half can [`check`] it without asking the service. A pass is
//! useless without the user's own key, and cannot be taken back, so give it
//! only a few minutes and ban users by not renewing it.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamspeak_protocol as pb;
pub use beamspeak_protocol::AgentToken;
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

    /// Lets whoever holds `key` into the servers at these URLs. Invalid URLs
    /// are left out. People with several keys have an `account`, with a name
    /// that is empty until they have chosen one.
    pub fn issue(
        &self,
        key: [u8; 32],
        account: Option<([u8; 32], &str)>,
        urls: &[&str],
        expires: SystemTime,
    ) -> Vec<u8> {
        let since = expires.duration_since(UNIX_EPOCH).unwrap_or_default();
        let pass = pb::Pass {
            public_key: key.to_vec().into(),
            account: account.map(|it| it.0.to_vec()).unwrap_or_default().into(),
            name: account.map(|it| it.1.into()).unwrap_or_default(),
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

impl Issuer {
    /// Signs `data`, which [`open`] returns for the same purpose only.
    pub fn seal(&self, purpose: &str, data: &[u8]) -> Vec<u8> {
        let signature = self.0.sign(&payload(purpose, data));
        [&signature.to_bytes(), data].concat()
    }

    /// Lets an agent act for someone at one URL.
    pub fn issue_token(&self, token: &AgentToken) -> Vec<u8> {
        self.seal(AGENT, &token.encode_to_vec())
    }
}

const AGENT: &str = "agent";

fn payload(purpose: &str, data: &[u8]) -> Vec<u8> {
    [b"beamspeak-", purpose.as_bytes(), b"-v1\0", data].concat()
}

/// What one of the issuers sealed for this purpose.
pub fn open<'a>(purpose: &str, sealed: &'a [u8], issuers: &[VerifyingKey]) -> Option<&'a [u8]> {
    let (signature, data) = sealed.split_first_chunk::<64>()?;
    let signature = Signature::from_bytes(signature);
    let payload = payload(purpose, data);
    let vouches = |issuer: &VerifyingKey| issuer.verify_strict(&payload, &signature).is_ok();
    issuers.iter().any(vouches).then_some(data)
}

/// Whether a token is good for the server at `resource`.
pub fn check_token(
    token: &[u8],
    issuers: &[VerifyingKey],
    resource: &str,
    now: SystemTime,
) -> Result<AgentToken, Problem> {
    let data = open(AGENT, token, issuers).ok_or(Problem::UnknownIssuer)?;
    let token = AgentToken::decode(data).map_err(|_| Problem::Malformed)?;
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    if token.account.len() != 32 || !pb::is_name(&token.name) || !pb::is_name(&token.agent) {
        Err(Problem::Malformed)
    } else if token.resource != resource {
        Err(Problem::OtherServer)
    } else if u128::from(token.expires_ms) <= now.as_millis() {
        Err(Problem::Expired)
    } else {
        Ok(token)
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

/// What a good pass says.
#[derive(Debug, Clone, PartialEq)]
pub struct Holder {
    /// Their account, or else their key.
    pub user: [u8; 32],
    /// What nobody else's account is called, if they have chosen it.
    pub name: Option<String>,
    pub expires: SystemTime,
}

/// Whether `pass` lets whoever holds `key` into the server at `address`. They
/// must have proven separately that they do.
pub fn check(
    pass: &[u8],
    issuers: &[VerifyingKey],
    key: &[u8; 32],
    address: &str,
    now: SystemTime,
) -> Result<Holder, Problem> {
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
    let user = match &pass.account[..] {
        [] => *key,
        account => account.try_into().map_err(|_| Problem::Malformed)?,
    };
    if pass.public_key != key[..] {
        Err(Problem::OtherUser)
    } else if !pass.servers.iter().any(|server| server == address) {
        Err(Problem::OtherServer)
    } else if expires <= now {
        Err(Problem::Expired)
    } else {
        let name = Some(pass.name).filter(|name| pb::is_name(name));
        Ok(Holder {
            user,
            name,
            expires,
        })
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
        let account = Some(([9; 32], "Ann"));
        let pass = issuer.issue(USER, account, &["wss://World1.example/"], expires);

        let check = |pass: &[u8], user, address, now| check(pass, &trusted, user, address, now);
        let holder = |user, name: Option<&str>| {
            let name = name.map(String::from);
            Ok(Holder {
                user,
                name,
                expires,
            })
        };
        assert_eq!(check(&pass, &USER, HERE, now), holder([9; 32], Some("Ann")));
        let plain = issuer.issue(USER, None, &["wss://world1.example"], expires);
        assert_eq!(check(&plain, &USER, HERE, now), holder(USER, None));
        let expired = check(&pass, &USER, HERE, expires);
        assert_eq!(expired, Err(Problem::Expired));
        let stolen = check(&pass, &[2; 32], HERE, now);
        assert_eq!(stolen, Err(Problem::OtherUser));
        let elsewhere = check(&pass, &USER, "world2.example:443", now);
        assert_eq!(elsewhere, Err(Problem::OtherServer));

        let forged =
            Issuer::from_seed([7; 32]).issue(USER, None, &["wss://world1.example"], expires);
        let forged = check(&forged, &USER, HERE, now);
        assert_eq!(forged, Err(Problem::UnknownIssuer));
        assert_eq!(check(b"junk", &USER, HERE, now), Err(Problem::Malformed));
        assert_eq!(check(b"", &USER, HERE, now), Err(Problem::Malformed));
    }

    #[test]
    fn a_token_works_only_at_its_server() {
        let issuer = Issuer::from_seed([5; 32]);
        let trusted = [issuer.public_key()];
        let here = "https://world1.example/mcp";
        let token = AgentToken {
            account: vec![9; 32].into(),
            name: "Ann".into(),
            agent: "claude".into(),
            resource: here.into(),
            expires_ms: 1000,
        };
        let sealed = issuer.issue_token(&token);
        let check = |sealed: &[u8], resource, seconds| {
            let now = UNIX_EPOCH + Duration::from_secs(seconds);
            check_token(sealed, &trusted, resource, now)
        };
        assert_eq!(check(&sealed, here, 0), Ok(token.clone()));
        assert_eq!(check(&sealed, here, 1), Err(Problem::Expired));
        let elsewhere = check(&sealed, "https://world2.example/mcp", 0);
        assert_eq!(elsewhere, Err(Problem::OtherServer));
        let other = issuer.seal("client", &token.encode_to_vec());
        assert_eq!(check(&other, here, 0), Err(Problem::UnknownIssuer));
        let forged = Issuer::from_seed([6; 32]).issue_token(&token);
        assert_eq!(check(&forged, here, 0), Err(Problem::UnknownIssuer));
        assert_eq!(check(b"junk", here, 0), Err(Problem::UnknownIssuer));
    }

    #[test]
    fn no_byte_of_a_pass_can_be_changed() {
        let issuer = Issuer::from_seed([5; 32]);
        let expires = UNIX_EPOCH + Duration::from_secs(60);
        let pass = issuer.issue(USER, None, &["wss://world1.example"], expires);
        let trusted = [issuer.public_key()];
        for index in 0..pass.len() {
            let mut changed = pass.clone();
            changed[index] ^= 1;
            let result = check(&changed, &trusted, &USER, HERE, UNIX_EPOCH);
            assert!(result.is_err(), "byte {index}");
        }
    }
}
