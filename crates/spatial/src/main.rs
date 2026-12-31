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
mod panels;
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
        panels::plugin,
        hud::plugin,
        screens::plugin,
        arrange::plugin,
    ));
}

#[derive(Resource)]
struct Return {
    #[cfg(not(target_arch = "wasm32"))]
    profile: beamspeak_native::Profile,
    saved: Option<(String, String)>,
    pending: bool,
}

impl Return {
    fn remember(&mut self, place: Option<(String, String)>) {
        if self.saved == place {
            return;
        }
        self.saved = place;
        let room = self
            .saved
            .as_ref()
            .map(|(url, channel)| (url.as_str(), channel.as_str()));
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(error) = self.profile.save_last_room(room) {
            eprintln!("Could not remember the tower: {error}");
        }
        #[cfg(target_arch = "wasm32")]
        beamspeak_browser::save_last_room(room);
    }
}

fn return_quietly(
    client: NonSend<world::Client>,
    mut place: ResMut<Return>,
    mut panels: ResMut<panels::Panels>,
    mut phone: ResMut<phone::Phone>,
    mut typing: ResMut<world::Typing>,
    #[cfg(not(target_arch = "wasm32"))] mut exit: MessageWriter<AppExit>,
) {
    if panels.leaving {
        place.remember(None);
        #[cfg(target_arch = "wasm32")]
        if client.0.shutdown() {
            let _ = beamspeak_browser::window().location().replace("./");
        }
        #[cfg(not(target_arch = "wasm32"))]
        exit.write(AppExit::Success);
        return;
    }
    let state = client.0.state.borrow();
    let same = place
        .saved
        .as_ref()
        .filter(|(url, _)| url == &state.server)
        .map(|(_, name)| name.clone());
    if !state.is_admitted() || state.is_guest {
        if same.is_some() {
            place.remember(None);
        }
        place.pending = false;
        return;
    }
    if panels.open() || phone.is_out() || typing.0.is_some() || state.preview.is_some() {
        place.pending = false;
    }
    if !state.is_online()
        || state.preview.is_some()
        || !state.channels_ready
        || beamspeak_core::room_record((&state.server, "")).is_none()
    {
        return;
    }
    let mut channel = same.unwrap_or_default();
    if std::mem::take(&mut place.pending) && panels::ordinary(&channel) {
        drop(state);
        panels.notify(&channel, &mut phone, &mut typing);
        client.0.update(move |c| c.show_channel(&channel));
        return;
    }
    if let Some(chat) = client.0.phone.borrow().as_ref()
        && chat.server == state.server
        && panels::ordinary(&chat.channel)
    {
        if chat.is_online() && !chat.is_guest && chat.closed.is_none() {
            channel.clone_from(&chat.channel);
        } else if chat.channel == channel && (!chat.is_admitted() || chat.closed.is_some()) {
            channel.clear();
        }
    }
    place.remember(Some((state.server.clone(), channel)));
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
