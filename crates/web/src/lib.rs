//! The BeamSpeak client for browsers.
//!
//! Connects the page to a [`beamspeak_browser::Engine`].

#![cfg(target_arch = "wasm32")]

mod app;
mod dom;
mod markdown;
mod mention;
mod menu;
mod page;

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
fn start() -> Result<(), JsValue> {
    app::start().map_err(|err| JsValue::from_str(&err))
}
