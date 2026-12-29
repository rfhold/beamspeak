//! Fills the page and connects to the server named in its address.

use std::cell::Cell;
use std::rc::Rc;

use beamspeak_browser::{
    Config, Engine, default_server, document, gave_up, load_alias, load_identity, returned, window,
};
use beamspeak_core::parse_server;
use beamspeak_tower::{CHANNEL, HEARING};
use bevy::prelude::*;
use bevy::render::error_handler::{RenderErrorHandler, RenderErrorPolicy};
use wasm_bindgen::prelude::*;
use web_sys::{HtmlInputElement, UrlSearchParams};

use crate::phone::Phone;
use crate::touch::TouchScreen;
use crate::world::Client;

pub fn run() {
    match connect() {
        Ok((mut engine, sign_in)) => {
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
            // Bevy ends then, which would look as if everything froze.
            app.insert_resource(RenderErrorHandler(|error, _, _| {
                show_problem(&format!("The tower cannot be drawn: {}", error.description));
                RenderErrorPolicy::StopRendering
            }));
            app.world_mut().spawn(Camera3d::default());
            let touch = document()
                .body()
                .is_some_and(|body| body.class_list().contains("touch"));
            app.insert_resource(TouchScreen(touch));
            app.insert_non_send(listen_for_words())
                .add_systems(Update, say);
            crate::notices::start(&mut app, &mut engine);
            crate::add_client(&mut app, engine, sign_in);
            app.run();
        }
        Err(problem) => show_problem(&problem),
    }
}

fn show_problem(problem: &str) {
    if let Some(element) = document().get_element_by_id("problem") {
        element.set_text_content(Some(problem));
        element.set_class_name("");
        let _ = element.remove_attribute("hidden");
    }
}

pub const HAS_TEXT_CLIENT: bool = true;

/// Goes to the page of the client without 3D, which connects at once. Takes the
/// invite along if the user has yet to accept it.
pub fn open_text_client(is_invited: bool) {
    let mut server = server();
    if !is_invited {
        server = parse_server(&server).0;
    }
    let server = String::from(js_sys::encode_uri_component(&server));
    let _ = window().location().assign(&format!("./?server={server}"));
}

/// The page's own text field, which phones need to show their keyboard, and
/// whether the user is done typing.
struct Words {
    field: Option<HtmlInputElement>,
    done: Rc<Cell<bool>>,
}

fn listen_for_words() -> Words {
    let done = Rc::new(Cell::new(false));
    let field = document().get_element_by_id("words");
    if let Some(form) = document().get_element_by_id("say") {
        let done = done.clone();
        let listener = Closure::<dyn Fn(web_sys::Event)>::new(move |event: web_sys::Event| {
            event.prevent_default();
            done.set(true);
        });
        let _ = form.add_event_listener_with_callback("submit", listener.as_ref().unchecked_ref());
        listener.forget();
    }
    Words {
        field: field.and_then(|field| field.dyn_into().ok()),
        done,
    }
}

fn say(words: NonSend<Words>, client: NonSend<Client>, mut phone: ResMut<Phone>) {
    if let Some(field) = &words.field {
        let purpose = phone.purpose(&client);
        let mut letters = purpose.chars();
        let first = letters.next().map(|it| it.to_ascii_uppercase());
        let hint: String = first.into_iter().chain(letters).collect();
        if field.placeholder() != hint {
            field.set_placeholder(&hint);
            let _ = field.set_attribute("aria-label", &hint);
            // What was meant for one place must not get to another.
            field.set_value("");
        }
    }
    let Some(field) = words.field.as_ref().filter(|_| words.done.take()) else {
        return;
    };
    // What cannot be sent stays, so that it can be sent later.
    if phone.is_ready(&client) {
        let line = field.value().trim().to_string();
        field.set_value("");
        phone.enter(line, &client);
    }
}

/// As named in the page's address.
fn server() -> String {
    let search = window().location().search().unwrap_or_default();
    let search = UrlSearchParams::new_with_str(&search).ok();
    search
        .and_then(|search| search.get("server"))
        .unwrap_or_else(default_server)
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
    let engine = Engine::start(Config {
        url: server(),
        identity: load_identity()?,
        sign_in: returned,
        alias: load_alias(),
        direct_voice: false,
        hearing: Some(HEARING),
    })?;
    engine.update(|client| client.join(CHANNEL));
    Ok((engine, sign_in))
}
