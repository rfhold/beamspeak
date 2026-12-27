use beamspeak_protocol::login_payload;
use ed25519_dalek::{Signer, SigningKey};
use std::sync::Arc;
use zeroize::Zeroizing;

use crate::keys::{Archive, Memory};

/// A user's key pair. The public key is their pseudonym.
#[derive(Clone)]
pub struct Identity {
    signing: SigningKey,
    pub(crate) archive: Arc<dyn Archive>,
    pub(crate) archive_key: Zeroizing<[u8; 32]>,
    pub(crate) transient: Arc<Memory>,
}

impl Identity {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed)?;
        Ok(Self::from_seed(seed))
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&seed),
            archive: Arc::new(Memory::default()),
            archive_key: Zeroizing::new(seed),
            transient: Arc::new(Memory::default()),
        }
    }

    /// OS-protected credentials contain independent signing and history keys.
    /// A legacy signing seed by itself must not unlock the history.
    pub fn from_device(bytes: &[u8]) -> Option<Self> {
        let (seed, key) = bytes.split_first_chunk::<32>()?;
        let mut identity = Self::from_seed(*seed);
        identity.archive_key = Zeroizing::new(key.try_into().ok()?);
        Some(identity)
    }

    /// Storage for encrypted one-use keys and retained conversation keys.
    pub fn with_archive(mut self, archive: impl Archive + 'static) -> Self {
        archive.prune(crate::keys::now());
        self.archive = Arc::new(archive);
        self
    }

    pub(crate) fn signature(&self, payload: &[u8]) -> Vec<u8> {
        self.signing.sign(payload).to_bytes().to_vec()
    }

    /// The secret to store. Whoever has it is this user.
    pub fn seed(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// Answers the login challenge of the server at `address`. This must be
    /// where the client connected to, not what the server claims: otherwise a
    /// malicious server can log in elsewhere as this user. For the same reason
    /// `gateway` must name the server that passes this on, if one does.
    pub fn sign(&self, address: &str, gateway: &str, challenge: &[u8]) -> [u8; 64] {
        let payload = login_payload(address, gateway, challenge, &self.public_key());
        self.signing.sign(&payload).to_bytes()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The opposite of [`hex`].
pub fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let byte = |i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok();
    (0..text.len()).step_by(2).map(byte).collect()
}

/// A short display name for a public key. Easy to imitate, so not proof of
/// who someone is.
pub(crate) fn name(public_key: &[u8]) -> String {
    hex(&public_key[..public_key.len().min(4)])
}
