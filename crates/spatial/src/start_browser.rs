//! Fills the page and connects to the server named in its address.

use beamspeak_browser::{
    Config, Engine, default_server, document, gave_up, load_alias, load_identity, returned, window,
};
use beamspeak_tower::{CHANNEL, HEARING};
use bevy::prelude::*;
use web_sys::UrlSearchParams;

pub fn run() {
    match connect() {
        Ok((engine, sign_in)) => {
            let window = Window {
                canvas: Some("#tower".into()),
                resolution: size().into(),
                fit_canvas_to_parent: true,
                ..default()
            };
            let mut app = App::new();
            app.add_plugins(DefaultPlugins.set(WindowPlugin {
                primary_window: Some(window),
                ..default()
            }));
            app.world_mut().spawn(Camera3d::default());
            crate::add_client(&mut app, engine, sign_in);
            app.run();
        }
        Err(problem) => {
            if let Some(element) = document().get_element_by_id("problem") {
                element.set_text_content(Some(&problem));
            }
        }
    }
}

/// What the page has room for. The default can be more than the browser manages.
fn size() -> (u32, u32) {
    let view = document().get_element_by_id("view");
    let size = view.map(|view| (view.client_width(), view.client_height()));
    let (width, height) = size.unwrap_or((640, 360));
    (width.max(1) as u32, height.max(1) as u32)
}

/// Also tells whether to have the user sign in if need be.
fn connect() -> Result<(Engine, bool), String> {
    let returned = returned();
    // Going back from there should not lead there again.
    let sign_in = returned.is_none() && !gave_up();
    let search = window().location().search().unwrap_or_default();
    let search = UrlSearchParams::new_with_str(&search).ok();
    let engine = Engine::start(Config {
        url: search
            .and_then(|search| search.get("server"))
            .unwrap_or_else(default_server),
        through: None,
        identity: load_identity()?,
        sign_in: returned,
        alias: load_alias(),
        direct_voice: false,
        hearing: Some(HEARING),
    })?;
    engine.update(|client| client.join(CHANNEL));
    Ok((engine, sign_in))
}
