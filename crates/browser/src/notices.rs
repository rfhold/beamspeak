//! Notifications outside of the page, if the user wants them. They work while
//! the page is open.

use std::collections::HashMap;
use std::rc::Rc;

use beamspeak_core::{Alert, Ring};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Notification, NotificationOptions, NotificationPermission};

use crate::window;

const KEY: &str = "beamspeak-notify";
const CALL: &str = "call ";

/// Goes to a channel or conversation on the server with this URL. Without one,
/// to the user's contacts.
type Open = Rc<dyn Fn(&str, &str)>;

#[derive(Default)]
pub struct Notices {
    open: Option<Open>,
    /// By tag.
    shown: HashMap<String, Notification>,
}

fn notify(tag: &str, title: &str, body: &str, stays: bool) -> Result<Notification, JsValue> {
    let options = NotificationOptions::new();
    options.set_tag(tag);
    options.set_body(body);
    options.set_icon("icon-192.png");
    options.set_require_interaction(stays);
    Notification::new_with_options(title, &options)
}

impl Notices {
    pub fn is_supported() -> bool {
        js_sys::Reflect::has(&window(), &"Notification".into()).unwrap_or(false)
    }

    /// Whether the user wants them and the browser allows them.
    pub fn are_on() -> bool {
        let storage = window().local_storage().ok().flatten();
        let wanted = storage.and_then(|it| it.get_item(KEY).ok().flatten());
        Self::is_supported()
            && wanted.is_some()
            && Notification::permission() == NotificationPermission::Granted
    }

    pub fn remember(on: bool) {
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = match on {
                true => storage.set_item(KEY, "yes"),
                false => storage.remove_item(KEY),
            };
        }
    }

    /// Has the browser ask the user. Otherwise says why there are none.
    pub async fn turn_on() -> Result<(), &'static str> {
        const REFUSED: &str = "Your browser does not let this page notify you. You can change that \
                               in the browser's settings for this page.";
        let asked = Notification::request_permission().map_err(|_| REFUSED)?;
        let answer = JsFuture::from(asked).await;
        if answer.is_err() || Notification::permission() != NotificationPermission::Granted {
            return Err(REFUSED);
        }
        // Only trying shows whether the browser has them for pages.
        let first = notify("first", "Notifications are on", "", false);
        first.map_err(|_| "This browser cannot show notifications of a page.")?;
        Self::remember(true);
        Ok(())
    }

    /// Calls this with where to go when the user clicks one.
    pub fn on_open(&mut self, open: impl Fn(&str, &str) + 'static) {
        self.open = Some(Rc::new(open));
    }

    pub fn alert(&mut self, it: &Alert) {
        self.show(&it.tag, (&it.server, &it.scope), &it.title, &it.body, false);
    }

    /// Shows these calls, and no others any more.
    pub fn follow_calls(&mut self, ringing: &[Ring], is_attentive: bool) {
        let tag = |ring: &Ring| format!("{CALL}{}", ring.id);
        let over = self.shown.keys().filter(|it| it.starts_with(CALL));
        let over = over.filter(|it| !ringing.iter().any(|ring| tag(ring) == **it));
        for tag in over.cloned().collect::<Vec<_>>() {
            self.close(&tag);
        }
        for ring in ringing.iter().filter(|it| !it.quiet && !is_attentive) {
            let (tag, place) = (tag(ring), (&*ring.server, &*ring.scope));
            if !self.shown.contains_key(&tag) {
                self.show(&tag, place, &ring.title(), "", true);
            }
        }
    }

    fn show(&mut self, tag: &str, place: (&str, &str), title: &str, body: &str, stays: bool) {
        let Some(open) = self.open.clone().filter(|_| Self::are_on()) else {
            return;
        };
        let Ok(notice) = notify(tag, title, body, stays) else {
            return;
        };
        let (server, scope) = (place.0.to_owned(), place.1.to_owned());
        let clicked = notice.clone();
        let on_click = Closure::once_into_js(move || {
            clicked.close();
            let _ = window().focus();
            open(&server, &scope);
        });
        notice.set_onclick(Some(on_click.unchecked_ref()));
        self.shown.insert(tag.into(), notice);
    }

    pub fn close(&mut self, tag: &str) {
        if let Some(notice) = self.shown.remove(tag) {
            notice.close();
        }
    }

    pub fn close_all(&mut self) {
        for (_, notice) in self.shown.drain() {
            notice.close();
        }
    }
}
