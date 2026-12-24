use beamspeak_core::{Identity, hex};

use crate::{describe, window};

const KEY: &str = "beamspeak.identity";

/// Loads the user's key from local storage, creating it on the first visit.
/// Any script on this origin can read it.
pub fn load_identity() -> Result<Identity, String> {
    let storage = window().local_storage().map_err(describe)?;
    let storage = storage.ok_or("this page needs local storage")?;
    if let Some(text) = storage.get_item(KEY).map_err(describe)? {
        let seed = parse(&text).ok_or("the stored key is damaged")?;
        return Ok(Identity::from_seed(seed));
    }
    let identity = Identity::generate().map_err(|err| err.to_string())?;
    let text = hex(&identity.seed());
    storage.set_item(KEY, &text).map_err(describe)?;
    Ok(identity)
}

fn parse(text: &str) -> Option<[u8; 32]> {
    let byte = |i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok();
    let bytes: Option<Vec<u8>> = (0..text.len()).step_by(2).map(byte).collect();
    bytes?.try_into().ok()
}
