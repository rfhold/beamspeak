use beamspeak_protocol::login_payload;
use ed25519_dalek::{Signer, SigningKey};

/// A user's key pair. The public key is their pseudonym.
#[derive(Clone)]
pub struct Identity(SigningKey);

impl Identity {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed)?;
        Ok(Self::from_seed(seed))
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    /// The secret to store. Whoever has it is this user.
    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    /// Answers the login challenge of the server at `address`. This must be
    /// where the client connected to, not what the server claims: otherwise a
    /// malicious server can log in elsewhere as this user. For the same reason
    /// `gateway` must name the server that passes this on, if one does.
    pub fn sign(&self, address: &str, gateway: &str, challenge: &[u8]) -> [u8; 64] {
        let payload = login_payload(address, gateway, challenge, &self.public_key());
        self.0.sign(&payload).to_bytes()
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
