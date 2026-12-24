//! Fills the page and connects to the server named in its address.

use beamspeak_browser::{Config, Engine, default_server, document, load_identity, window};
use beamspeak_tower::{CHANNEL, HEARING};
use bevy::prelude::*;
use web_sys::UrlSearchParams;

pub fn run() {
    match connect() {
        Ok(engine) => {
            let window = Window {
                canvas: Some("#tower".into()),
                fit_canvas_to_parent: true,
                ..default()
            };
            let mut app = App::new();
            app.add_plugins(DefaultPlugins.set(WindowPlugin {
                primary_window: Some(window),
                ..default()
            }));
            app.world_mut().spawn(Camera3d::default());
            crate::add_client(&mut app, engine);
            app.run();
        }
        Err(problem) => {
            if let Some(element) = document().get_element_by_id("problem") {
                element.set_text_content(Some(&problem));
            }
        }
    }
}

fn connect() -> Result<Engine, String> {
    let search = window().location().search().unwrap_or_default();
    let search = UrlSearchParams::new_with_str(&search).ok();
    let engine = Engine::start(Config {
        url: search
            .and_then(|search| search.get("server"))
            .unwrap_or_else(default_server),
        through: None,
        identity: load_identity()?,
        direct_voice: false,
        hearing: Some(HEARING),
    })?;
    engine.update(|client| client.join(CHANNEL));
    Ok(engine)
}
