//! The option for notifications outside of the page.

use beamspeak_browser::Notices;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Event, HtmlElement, HtmlInputElement};

use crate::dom::{get, listen, set_text};

/// Lets the user turn them on and off.
pub fn offer() {
    get::<HtmlElement>("notifying").set_hidden(!Notices::is_supported());
    get::<HtmlInputElement>("notify").set_checked(Notices::are_on());
    listen("notify", "change", |_: Event| {
        spawn_local(async {
            let field = get::<HtmlInputElement>("notify");
            Notices::remember(false);
            let result = match field.checked() {
                true => Notices::turn_on().await,
                false => Ok(()),
            };
            field.set_checked(Notices::are_on());
            set_text(&get("notify-problem"), result.err().unwrap_or_default());
        });
    });
}
