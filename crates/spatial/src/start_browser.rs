//! Fills the page and connects to the server named in its address.

use std::cell::Cell;
use std::rc::Rc;

use beamspeak_browser::{
    Config, Engine, default_server, document, gave_up, load_alias, load_identity, returned, window,
};
use beamspeak_core::{Attachment, FileKind, NewFile, State, parse_server};
use beamspeak_tower::{CHANNEL, HEARING};
use bevy::prelude::*;
use bevy::render::error_handler::{RenderErrorHandler, RenderErrorPolicy};
use tokio::sync::oneshot;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    HtmlDialogElement, HtmlElement, HtmlInputElement, HtmlMediaElement, UrlSearchParams,
};

use crate::panels::Panels;
use crate::phone::Phone;
use crate::touch::TouchScreen;
use crate::world::{Client, Typing};

pub fn run() {
    match connect() {
        Ok((mut engine, sign_in, place)) => {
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
            app.insert_resource(place)
                .add_systems(PostUpdate, crate::return_quietly);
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

/// Keep the destination through the sign-in redirect even after revocation.
pub fn pin_server(home: &str) {
    if server().is_none()
        && let Ok(history) = window().history()
    {
        let url = format!(
            "?server={}",
            String::from(js_sys::encode_uri_component(home))
        );
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
    }
}

/// Goes to the page of the client without 3D, which connects at once. Takes the
/// invite along if the user has yet to accept it.
pub fn open_text_client(home: &str, is_invited: bool) {
    let mut server = server().unwrap_or_else(|| home.into());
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

fn say(
    words: NonSend<Words>,
    client: NonSend<Client>,
    mut phone: ResMut<Phone>,
    mut panels: ResMut<Panels>,
    mut typing: ResMut<Typing>,
) {
    if let Some(field) = &words.field {
        let open = panels.open();
        let form = field
            .parent_element()
            .and_then(|e| e.dyn_into::<HtmlElement>().ok());
        if let Some(form) = form {
            let display = if open { "grid" } else { "" };
            if form.style().get_property_value("display").as_deref() != Ok(display) {
                let _ = form.style().set_property("display", display);
                field.set_value("");
                words.done.set(false);
            }
        }
        if open {
            panels.input(field, words.done.take(), &client, &mut typing);
            return;
        }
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

#[derive(Default)]
pub struct Browser {
    reply: Option<oneshot::Receiver<String>>,
    pub previous: Option<String>,
}

impl Browser {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn result(&mut self) -> Option<String> {
        self.reply.as_mut()?.try_recv().ok()
    }

    fn run(&mut self, work: impl Future<Output = String> + 'static) {
        let (post, receive) = oneshot::channel();
        self.reply = Some(receive);
        spawn_local(async move {
            let _ = post.send(work.await);
        });
    }

    pub fn notify(&mut self, on: bool) {
        use beamspeak_browser::Notices;
        if on {
            self.run(async {
                Notices::turn_on()
                    .await
                    .err()
                    .unwrap_or("Notifications enabled.")
                    .into()
            });
        } else {
            Notices::remember(false);
        }
    }

    pub fn copy(&mut self, text: &str) {
        let clipboard = window().navigator().clipboard();
        let text = text.to_owned();
        self.run(async move {
            if !clipboard.is_undefined()
                && JsFuture::from(clipboard.write_text(&text)).await.is_ok()
            {
                "Copied.".into()
            } else {
                "Could not copy. Check browser permissions.".into()
            }
        });
    }
}

pub fn pick(state: State, already: usize) -> oneshot::Receiver<Result<Vec<NewFile>, String>> {
    let (post, receive) = oneshot::channel();
    let post = std::cell::RefCell::new(Some(post));
    beamspeak_browser::pick_files(move |files| {
        let Some(post) = post.take() else {
            return;
        };
        if files.len() + already > beamspeak_core::MAX_FILES {
            let _ = post.send(Err("Too many files.".into()));
            return;
        }
        for file in &files {
            if let Err(why) = state.check_file(&file.name(), file.size() as u64) {
                let _ = post.send(Err(why));
                return;
            }
        }
        spawn_local(async move {
            let mut results = Vec::new();
            for file in files {
                if post.is_closed() {
                    return;
                }
                match beamspeak_browser::read_file(&file).await {
                    Ok(file) => results.push(file),
                    Err(why) => {
                        let _ = post.send(Err(why));
                        return;
                    }
                }
            }
            let _ = post.send(Ok(results));
        });
    });
    receive
}

pub fn open_file(file: &Attachment, bytes: &[u8], play: bool) -> String {
    use beamspeak_browser::{link_file, save_file, unlink};
    if !play {
        let url = link_file(bytes, "application/octet-stream");
        save_file(&url, &file.name);
        let revoke = Closure::once_into_js(move || unlink(&url));
        let _ = window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 30000);
        return "Download requested.".into();
    }
    let tag = match file.kind() {
        FileKind::Video => "video",
        FileKind::Sound => "audio",
        _ => return "Unsupported type.".into(),
    };
    let url = link_file(bytes, &file.media_type);
    if player(tag, &url).is_err() {
        unlink(&url);
        return "Could not open player.".into();
    }
    String::new()
}

fn player(tag: &str, url: &str) -> Result<(), JsValue> {
    let doc = document();
    let dialog: HtmlDialogElement = doc.create_element("dialog")?.dyn_into()?;
    let media: HtmlMediaElement = doc.create_element(tag)?.dyn_into()?;
    media.set_controls(true);
    media.style().set_property("max-width", "85vw")?;
    media.style().set_property("max-height", "75vh")?;
    media.set_src(url);
    dialog.append_child(&media)?;
    let close = doc.create_element("button")?;
    close.set_text_content(Some("Close"));
    let modal = dialog.clone();
    let click = Closure::<dyn Fn()>::new(move || modal.close()).into_js_value();
    close.add_event_listener_with_callback("click", click.unchecked_ref())?;
    dialog.append_child(&close)?;
    let modal = dialog.clone();
    let url = url.to_owned();
    let done = Closure::once_into_js(move || {
        let _ = media.pause();
        beamspeak_browser::unlink(&url);
        modal.remove();
    });
    dialog.add_event_listener_with_callback("close", done.unchecked_ref())?;
    doc.body().ok_or(JsValue::NULL)?.append_child(&dialog)?;
    dialog.show_modal()
}

/// As named in the page's address.
fn server() -> Option<String> {
    let search = window().location().search().unwrap_or_default();
    let search = UrlSearchParams::new_with_str(&search).ok();
    search.and_then(|search| search.get("server"))
}

/// What the page has room for. The default can be more than the browser manages.
fn size() -> (u32, u32) {
    let view = document().get_element_by_id("view");
    let size = view.map(|view| (view.client_width(), view.client_height()));
    let (width, height) = size.unwrap_or((640, 360));
    (width.max(1) as u32, height.max(1) as u32)
}

/// Also tells whether to have the user sign in if need be.
fn connect() -> Result<(Engine, bool, crate::Return), String> {
    let returned = returned();
    let saved = beamspeak_browser::last_room();
    let explicit = server();
    let cancelled = gave_up();
    let pending = explicit.is_none() && saved.is_some() && !cancelled && returned.is_none();
    let url = explicit
        .or_else(|| {
            saved
                .as_ref()
                .filter(|_| pending)
                .map(|(url, _)| url.clone())
        })
        .unwrap_or_else(default_server);
    // Going back from there should not lead there again.
    let sign_in = returned.is_none() && !cancelled && !pending;
    let engine = Engine::start(Config {
        url,
        identity: load_identity()?,
        sign_in: returned,
        alias: load_alias(),
        direct_voice: false,
        hearing: Some(HEARING),
    })?;
    engine.update(|client| client.join(CHANNEL));
    Ok((engine, sign_in, crate::Return { saved, pending }))
}
