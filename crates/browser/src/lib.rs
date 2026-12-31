//! The BeamSpeak client for programs that run in a browser.
//!
//! [`Engine`] runs a [`beamspeak_core::Client`] on the browser's own
//! WebSocket, WebRTC and audio, which bring their own Opus, jitter buffer and
//! echo canceller. It looks like the engine of `beamspeak-native`.
//!
//! The page needs an element `#playback` for voices.

#![cfg(target_arch = "wasm32")]

mod attention;
pub mod captions;
mod engine;
mod files;
mod identity;
mod link;
mod microphone;
mod notices;
mod ringer;
mod shares;
mod sign_in;
mod socket;
mod standing;
mod voice_meter;

use wasm_bindgen::prelude::*;
use web_sys::{Document, Window};

pub use attention::{is_attentive, on_attention};
pub use engine::{Config, Engine, Remote};
pub use files::{
    accept_files, link_file, on_seen, pick_files, picture, read_file, save_file, unlink,
    watch_element,
};
pub use identity::{last_room, load_alias, load_identity, save_alias, save_last_room};
pub use notices::Notices;
pub use ringer::Ringer;
pub use shares::{Capture, Pictures, can_share_screens};
pub use sign_in::{SignIn, gave_up, leave, returned};
pub use standing::{Standing, look_up};

pub fn window() -> Window {
    web_sys::window().expect("this runs in a page")
}

pub fn document() -> Document {
    window().document().expect("this runs in a page")
}

/// Where a server is if it runs beside this page.
pub fn default_server() -> String {
    let location = window().location();
    let host = location.hostname().unwrap_or_default();
    if location.protocol().is_ok_and(|it| it == "https:") {
        format!("wss://{host}")
    } else {
        format!("ws://{host}:8080")
    }
}

/// The human-readable part of a JavaScript exception.
fn describe(error: impl Into<JsValue>) -> String {
    let error = error.into();
    match error.dyn_ref::<js_sys::Error>() {
        Some(error) => error.message().into(),
        None => format!("{error:?}"),
    }
}
