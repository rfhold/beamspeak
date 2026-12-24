//! Ride the lift of a [tower](beamspeak_tower) full of servers and hear
//! whoever is near. Runs in a window and in browsers.

mod arrange;
mod building;
mod camera;
mod hud;
mod labels;
mod look;
mod people;
#[cfg_attr(target_arch = "wasm32", path = "start_browser.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "start_native.rs")]
mod start;
mod world;

#[cfg(target_arch = "wasm32")]
use beamspeak_browser::Engine;
#[cfg(not(target_arch = "wasm32"))]
use beamspeak_native::Engine;
use bevy::prelude::*;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    start::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {
    start::run();
}

/// Everything but the window.
fn add_client(app: &mut App, engine: Engine) {
    app.insert_non_send(world::Client(engine)).add_plugins((
        look::plugin,
        world::plugin,
        building::plugin,
        people::plugin,
        camera::plugin,
        labels::plugin,
        hud::plugin,
        arrange::plugin,
    ));
}
