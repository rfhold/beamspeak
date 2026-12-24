//! Connects what the user does on the page to an engine, and shows the result.

use std::cell::RefCell;
use std::rc::Rc;

use beamspeak_browser::{Config, Engine, load_identity};
use beamspeak_core::{Client, Identity, TICK};
use gloo_timers::callback::Interval;
use wasm_bindgen::JsCast;
use web_sys::{Element, Event, HtmlInputElement, KeyboardEvent};

use crate::dom::{get, listen};
use crate::page::{self, Page};

struct App {
    identity: Identity,
    page: Page,
    /// Present while connected or trying to be.
    engine: Option<Engine>,
}

#[derive(Clone)]
struct Handle(Rc<RefCell<App>>);

pub fn start() -> Result<(), String> {
    let app = Handle(Rc::new(RefCell::new(App {
        identity: load_identity()?,
        page: Page::new(),
        engine: None,
    })));
    app.listen();
    let refresh = move || app.0.borrow_mut().refresh();
    Interval::new(TICK.as_millis() as u32, refresh).forget();
    Ok(())
}

impl Handle {
    fn listen(&self) {
        let on_submit = |id, action: fn(&Self)| {
            let app = self.clone();
            page::on_submit(id, move || action(&app));
        };
        on_submit("connect", Self::connect);
        on_submit("new-channel", Self::enter_channel);
        on_submit("composer", Self::say);

        let on = |id, event, action: fn(&Self)| {
            let app = self.clone();
            listen(id, event, move |_: Event| action(&app));
        };
        on("visit", "click", |_| page::visit_tower());
        on("leave", "click", Self::leave);
        on("voice", "click", Self::toggle_voice);
        on("mute", "click", Self::toggle_mute);
        on("microphone", "change", |app| {
            if let Some(engine) = &app.0.borrow().engine {
                engine.choose_microphone(page::chosen_microphone());
            }
        });
        on("text", "input", |app| {
            app.0.borrow().page.check_message();
        });
        on("latest", "click", |app| {
            app.0.borrow().page.scroll_to_latest();
        });

        for id in ["voice", "mute", "send", "latest"] {
            // Whoever is typing can go on.
            listen(id, "mousedown", |event: Event| event.prevent_default());
        }

        let app = self.clone();
        listen("channels", "click", move |event: Event| {
            let target = event.target().map(|target| target.unchecked_into());
            let button = target.and_then(|it: Element| it.closest("button").ok()?);
            if let Some(channel) = button.and_then(|it| it.get_attribute("data-channel")) {
                app.join(&channel);
            }
        });
        let app = self.clone();
        listen("text", "keydown", move |event: KeyboardEvent| {
            // While composing, Enter accepts what an input method suggests.
            if event.key() == "Enter" && !event.shift_key() && !event.is_composing() {
                event.prevent_default();
                app.say();
            }
        });
        let app = self.clone();
        // The same keys as in the other clients.
        listen("page", "keydown", move |event: KeyboardEvent| {
            let action = match event.key().as_str() {
                "F2" => Self::toggle_voice,
                "F3" => Self::toggle_mute,
                _ => return,
            };
            if app.0.borrow().engine.is_none() {
                return;
            }
            event.prevent_default();
            if !event.repeat() {
                action(&app);
            }
        });
    }

    fn connect(&self) {
        let value = |id| get::<HtmlInputElement>(id).value().trim().to_string();
        let (url, through) = (value("server"), value("through"));
        let mut app = self.0.borrow_mut();
        let started = Engine::start(Config {
            url: url.clone(),
            through: Some(through).filter(|through| !through.is_empty()),
            identity: app.identity.clone(),
            direct_voice: get::<HtmlInputElement>("direct").checked(),
            hearing: None,
        });
        match started {
            Ok(engine) => {
                app.page.open(&url);
                let channel = app.page.first_channel();
                engine.update(|client| client.join(&channel));
                app.engine = Some(engine);
                app.refresh();
            }
            Err(err) => app.page.close(&format!("Cannot connect: {err}")),
        }
    }

    fn leave(&self) {
        let mut app = self.0.borrow_mut();
        app.engine = None;
        app.page.close("");
    }

    fn enter_channel(&self) {
        let name = page::take("channel");
        let name = name.trim_start_matches('#');
        if !name.is_empty() {
            self.0.borrow_mut().page.list_channel(name);
            self.join(name);
        }
    }

    fn join(&self, channel: &str) {
        self.update(|client| client.join(channel));
        page::focus("text");
    }

    fn say(&self) {
        let text = self.0.borrow().page.take_message();
        if let Some(text) = text {
            self.update(|client| client.say(&text));
        }
    }

    fn toggle_voice(&self) {
        self.update(|client| {
            let state = client.state();
            let in_voice = !state.in_voice && state.is_online();
            client.set_voice(in_voice);
        });
    }

    fn toggle_mute(&self) {
        self.update(|client| {
            if client.state().in_voice {
                client.set_muted(!client.state().muted);
            }
        });
    }

    fn update(&self, change: impl FnOnce(&mut Client)) {
        let mut app = self.0.borrow_mut();
        if let Some(engine) = &app.engine {
            engine.update(change);
            app.refresh();
        }
    }
}

impl App {
    /// Shows what has changed.
    fn refresh(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        while let Ok(chat) = engine.chat.try_recv() {
            self.page.add_chat(chat);
        }
        // Fails only without an engine.
        if engine.state.has_changed().unwrap_or(false) || self.page.is_blank() {
            self.page.show(&engine.state.borrow_and_update());
        }
        if engine.microphones.has_changed().unwrap_or(false) {
            page::list_microphones(&engine.microphones.borrow_and_update());
        }
    }
}
