//! End-to-end encryption of encoded voice.

use std::collections::HashMap;

use sframe::CipherSuite;
use sframe::frame::validation::{ReplayAttackProtection, Tolerance};
use sframe::frame::{EncryptedFrameView, MediaFrameView, MonotonicCounter};
use sframe::key::{DecryptionKey, EncryptionKey};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

const SUITE: CipherSuite = CipherSuite::AesGcm256Sha512;
const WINDOW: usize = 128;

struct Sender {
    secret: Zeroizing<[u8; 32]>,
    key: EncryptionKey,
    counter: MonotonicCounter,
}

struct Receiver {
    secret: Zeroizing<[u8; 32]>,
    key: DecryptionKey,
    replay: ReplayAttackProtection,
}

struct Stream {
    playing: Receiver,
    next: Option<Receiver>,
}

/// One link. Use fresh secrets after removal, rotation or link restart.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Frames {
    sender: Option<Sender>,
    receivers: HashMap<u32, Stream>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Frames {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_sender(&mut self, id: u32, secret: &[u8]) {
        let kid = u64::from(id);
        if self
            .sender
            .as_ref()
            .is_some_and(|s| s.key.key_id() == kid && s.secret.as_slice() == secret)
        {
            return;
        }
        self.sender = None;
        if id != 0
            && let Ok(bytes) = secret.try_into()
            && let Ok(key) = EncryptionKey::derive_from(SUITE, kid, secret)
        {
            self.sender = Some(Sender {
                secret: Zeroizing::new(bytes),
                key,
                counter: MonotonicCounter::default(),
            });
        }
    }

    pub fn set_receiver(&mut self, id: u32, secret: &[u8]) {
        if self.receivers.get(&id).is_some_and(|r| {
            r.playing.secret.as_slice() == secret
                || r.next
                    .as_ref()
                    .is_some_and(|k| k.secret.as_slice() == secret)
        }) {
            return;
        }
        let kid = u64::from(id);
        if id != 0
            && let Ok(bytes) = secret.try_into()
            && let Ok(key) = DecryptionKey::derive_from(SUITE, kid, secret)
        {
            let receiver = Receiver {
                secret: Zeroizing::new(bytes),
                key,
                replay: ReplayAttackProtection::new(kid, Tolerance::new(WINDOW)),
            };
            // A join can take several signaling batches. Keep playing with
            // the current key until the first frame under its replacement.
            if let Some(stream) = self.receivers.get_mut(&id) {
                stream.next = Some(receiver);
            } else {
                self.receivers.insert(
                    id,
                    Stream {
                        playing: receiver,
                        next: None,
                    },
                );
            }
        } else {
            self.receivers.remove(&id);
        }
    }

    /// Whether there is a key to encrypt with.
    pub fn can_encrypt(&self) -> bool {
        self.sender.is_some()
    }

    pub fn encrypt(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() {
            return None;
        }
        let sender = self.sender.as_mut()?;
        let mut output = Vec::new();
        MediaFrameView::try_new(&mut sender.counter, &data)
            .ok()?
            .encrypt_into(&sender.key, &mut output)
            .ok()?;
        Some(output)
    }

    /// Pass zero only if the transport supplies no speaker ID.
    pub fn decrypt(&mut self, expected: u32, data: &[u8]) -> Option<Vec<u8>> {
        let frame = EncryptedFrameView::try_new(&data).ok()?;
        let id = u32::try_from(frame.header().key_id()).ok()?;
        if (expected != 0 && expected != id) || frame.cipher_text().len() <= SUITE.auth_tag_len() {
            return None;
        }
        let stream = self.receivers.get_mut(&id)?;
        let mut output = Vec::new();
        let receiver = &mut stream.playing;
        if frame
            .validated_decrypt_into(&receiver.key, &mut output, &mut receiver.replay)
            .is_err()
        {
            let receiver = stream.next.as_mut()?;
            output.clear();
            frame
                .validated_decrypt_into(&receiver.key, &mut output, &mut receiver.replay)
                .ok()?;
            stream.playing = stream.next.take()?;
        }
        Some(output)
    }
}

#[cfg(test)]
mod tests;
