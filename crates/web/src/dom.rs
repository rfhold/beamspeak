//! Shorthand for browser interfaces.

use wasm_bindgen::prelude::*;
use web_sys::Element;

pub use beamspeak_browser::document;

/// The element of `index.html` with this id.
pub fn get<T: JsCast>(id: &str) -> T {
    let element = document().get_element_by_id(id);
    let element = element.and_then(|element| element.dyn_into().ok());
    element.unwrap_or_else(|| panic!("index.html lacks #{id}"))
}

/// The first of these inside of it.
pub fn part<T: JsCast>(id: &str, tag: &str) -> T {
    let part = get::<Element>(id).query_selector(tag).ok().flatten();
    let part = part.and_then(|part| part.dyn_into().ok());
    part.unwrap_or_else(|| panic!("#{id} lacks its {tag}"))
}

pub fn create(tag: &str, class: &str) -> Element {
    let element = document().create_element(tag).expect("valid tag");
    if !class.is_empty() {
        element.set_class_name(class);
    }
    element
}

pub fn set(element: &Element, attribute: &str, value: &str) {
    element.set_attribute(attribute, value).expect("valid name");
}

/// Changes the text only if it differs, since screen readers read out changes.
pub fn set_text(element: &Element, text: &str) {
    if element.text_content().as_deref() != Some(text) {
        element.set_text_content(Some(text));
    }
}

/// Calls `action` on every `event`, for as long as the page is open.
pub fn listen<E: JsCast + 'static>(id: &str, event: &str, action: impl Fn(E) + 'static) {
    let listener = Closure::<dyn Fn(web_sys::Event)>::new(move |event: web_sys::Event| {
        action(event.unchecked_into());
    });
    get::<Element>(id)
        .add_event_listener_with_callback(event, listener.as_ref().unchecked_ref())
        .expect("valid listener");
    listener.forget();
}
