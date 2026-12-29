//! Whether the user looks at the page.

use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::EventTarget;

use crate::{document, window};

pub fn is_attentive() -> bool {
    document().has_focus().unwrap_or(true) && !document().hidden()
}

/// Calls this whenever [`is_attentive`] may have changed.
pub fn on_attention(changed: impl Fn() + 'static) {
    let changed = Rc::new(changed);
    let targets: [(EventTarget, _); 3] = [
        (window().into(), "focus"),
        (window().into(), "blur"),
        (document().into(), "visibilitychange"),
    ];
    for (target, event) in targets {
        let changed = changed.clone();
        let listener = Closure::<dyn Fn()>::new(move || {
            let changed = changed.clone();
            // Dialogs can cause this while something else is under way.
            spawn_local(async move { changed() });
        });
        let _ = target.add_event_listener_with_callback(event, listener.as_ref().unchecked_ref());
        listener.forget();
    }
}
