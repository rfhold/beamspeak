//! Ride the lift of a [tower](beamspeak_tower) full of servers and hear
//! whoever is near. Runs in a window and in browsers.
// Without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod arrange;
mod building;
mod camera;
#[cfg_attr(target_arch = "wasm32", path = "films_browser.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "films_native.rs")]
mod films;
mod hud;
mod labels;
mod look;
#[cfg_attr(target_arch = "wasm32", path = "notices_browser.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "notices_native.rs")]
mod notices;
mod people;
mod phone;
mod pictures;
mod screens;
#[cfg_attr(target_arch = "wasm32", path = "start_browser.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "start_native.rs")]
mod start;
mod touch;
mod world;

#[cfg(target_arch = "wasm32")]
use beamspeak_browser::Engine;
use beamspeak_core::Status;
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
fn add_client(app: &mut App, engine: Engine, sign_in: bool) {
    app.insert_resource(SignIn(sign_in));
    app.init_resource::<touch::TouchScreen>();
    app.add_systems(Update, sign_in_first);
    app.insert_non_send(world::Client(engine)).add_plugins((
        look::plugin,
        world::plugin,
        building::plugin,
        people::plugin,
        camera::plugin,
        labels::plugin,
        touch::plugin,
        phone::plugin,
        hud::plugin,
        screens::plugin,
        arrange::plugin,
    ));
}

/// Whether connecting includes signing in, because the user just asked for it.
#[derive(Resource)]
struct SignIn(bool);

fn sign_in_first(client: NonSend<world::Client>, mut wanted: ResMut<SignIn>) {
    if !wanted.0 {
        return;
    }
    let status = client.0.state.borrow().status.clone();
    if let Status::Online | Status::SignIn(_) = status {
        wanted.0 = false;
        // Does nothing while online.
        client.0.sign_in();
    }
}
