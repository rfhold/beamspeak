use beamspeak_core::{Identity, clean_alias};
use js_sys::Uint8Array;
use wasm_bindgen::prelude::*;

use crate::{describe, window};

#[wasm_bindgen(raw_module = "./identity.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = takeIdentity)]
    fn take_identity() -> Result<Uint8Array, JsValue>;
}

/// The page unlocks the device before starting either client.
pub fn load_identity() -> Result<Identity, String> {
    let bytes = take_identity().map_err(describe)?;
    let mut seed = [0; 64];
    if bytes.length() != seed.len() as u32 {
        return Err("the stored key is damaged".into());
    }
    bytes.copy_to(&mut seed);
    bytes.fill(0, 0, bytes.length());
    let identity = Identity::from_device(&seed).ok_or("invalid device keys")?;
    seed.fill(0);
    Ok(identity.with_archive(Records))
}

struct Records;

fn slot(name: &str) -> String {
    format!("beamspeak.keys.{name}")
}

impl beamspeak_core::Archive for Records {
    fn read(&self, name: &str) -> Option<Vec<u8>> {
        let storage = window().local_storage().ok()??;
        beamspeak_core::parse_hex(&storage.get_item(&slot(name)).ok()??)
    }

    fn write(&self, name: &str, data: &[u8]) -> bool {
        window()
            .local_storage()
            .ok()
            .flatten()
            .is_some_and(|storage| {
                storage
                    .set_item(&slot(name), &beamspeak_core::hex(data))
                    .is_ok()
            })
    }

    fn remove(&self, name: &str) {
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.remove_item(&slot(name));
        }
    }

    fn prune(&self, now_ms: u64) {
        let Ok(Some(storage)) = window().local_storage() else {
            return;
        };
        for index in (0..storage.length().unwrap_or(0)).rev() {
            if let Ok(Some(name)) = storage.key(index)
                && let Some(name) = name.strip_prefix("beamspeak.keys.")
                && let Some(record) = self.read(name)
                && beamspeak_core::key_expired(&record, now_ms)
            {
                self.remove(name);
            }
        }
    }
}

const ALIAS: &str = "beamspeak.alias";
const ROOM: &str = "beamspeak.room";

pub fn last_room() -> Option<(String, String)> {
    let storage = window().local_storage().ok()??;
    beamspeak_core::saved_room(&storage.get_item(ROOM).ok()??)
}

pub fn save_last_room(room: Option<(&str, &str)>) {
    if let Ok(Some(storage)) = window().local_storage() {
        if let Some(record) = room.and_then(beamspeak_core::room_record)
            && storage.set_item(ROOM, &record).is_ok()
        {
            return;
        }
        let _ = storage.remove_item(ROOM);
    }
}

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
