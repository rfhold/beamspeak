//! The BeamSpeak client for browsers.
//!
//! Connects the page to a [`beamspeak_browser::Engine`].

#![cfg(target_arch = "wasm32")]

mod actions;
mod app;
mod dom;
mod files;
mod markdown;
mod mention;
mod menu;
mod notices;
mod page;
mod shares;

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
fn start() -> Result<(), JsValue> {
    app::start().map_err(|err| JsValue::from_str(&err))
}
