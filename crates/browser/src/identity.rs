use beamspeak_core::{Identity, clean_alias, hex};

use crate::{describe, window};

const KEY: &str = "beamspeak.identity";

/// Loads the user's key from local storage, creating it on the first visit.
/// Any script on this origin can read it.
pub fn load_identity() -> Result<Identity, String> {
    let storage = window().local_storage().map_err(describe)?;
    let storage = storage.ok_or("this page needs local storage")?;
    if let Some(text) = storage.get_item(KEY).map_err(describe)? {
        let seed = parse_hex(&text).and_then(|seed| seed.try_into().ok());
        let seed = seed.ok_or("the stored key is damaged")?;
        return Ok(Identity::from_seed(seed));
    }
    let identity = Identity::generate().map_err(|err| err.to_string())?;
    let text = hex(&identity.seed());
    storage.set_item(KEY, &text).map_err(describe)?;
    Ok(identity)
}

const ALIAS: &str = "beamspeak.alias";

/// What the user last wanted to be called. Empty if nothing.
pub fn load_alias() -> String {
    let storage = window().local_storage().ok().flatten();
    let alias = storage.and_then(|storage| storage.get_item(ALIAS).ok()?);
    clean_alias(&alias.unwrap_or_default())
}

pub fn save_alias(alias: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        // Forgetting it would be no disaster.
        let _ = storage.set_item(ALIAS, alias);
    }
}

pub fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let byte = |i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok();
    (0..text.len()).step_by(2).map(byte).collect()
}
