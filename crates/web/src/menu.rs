//! Dropdowns that look the same in every browser: a button that shows what is
//! chosen, and a list that opens beside it.

use std::rc::Rc;

use wasm_bindgen::prelude::*;
use web_sys::{Element, Event, FocusEvent, HtmlButtonElement, HtmlElement, KeyboardEvent, Node};

use crate::dom::{create, get, listen, set, set_text};

fn part<T: JsCast>(id: &str, tag: &str) -> T {
    let part = get::<Element>(id).query_selector(tag).ok().flatten();
    let part = part.and_then(|part| part.dyn_into().ok());
    part.unwrap_or_else(|| panic!("#{id} lacks its {tag}"))
}

fn options(id: &str) -> Vec<HtmlElement> {
    let list = part::<Element>(id, "ul").children();
    let options = (0..list.length()).filter_map(|index| list.item(index));
    options.filter_map(|it| it.dyn_into().ok()).collect()
}

/// Offers these, given as label and value, with one of the values chosen.
pub fn fill(id: &str, choices: &[(String, String)], chosen: &str) {
    let list = part::<Element>(id, "ul");
    let known = options(id);
    let same = known.len() == choices.len()
        && known.iter().zip(choices).all(|(option, (label, value))| {
            option.text_content().as_ref() == Some(label)
                && option.get_attribute("data-value").as_ref() == Some(value)
        });
    if !same {
        open(id, false);
        list.set_text_content(None);
        for (label, value) in choices {
            let option = create("li", "");
            set(&option, "role", "option");
            set(&option, "tabindex", "-1");
            set(&option, "data-value", value);
            option.set_text_content(Some(label));
            list.append_child(&option).expect("valid child");
        }
    }
    choose(id, chosen);
}

/// Shows this one as chosen, or the first if there is no such value.
pub fn choose(id: &str, value: &str) {
    let options = options(id);
    let has = |option: &&HtmlElement| option.get_attribute("data-value").as_deref() == Some(value);
    let Some(chosen) = options.iter().find(has).or(options.first()) else {
        return;
    };
    for option in &options {
        let selected = if option == chosen { "true" } else { "false" };
        set(option, "aria-selected", selected);
    }
    let label = chosen.text_content().unwrap_or_default();
    set_text(&part(id, "button span"), &label);
}

/// The chosen value.
pub fn value(id: &str) -> String {
    let options = options(id);
    let chosen = options
        .iter()
        .find(|it| it.get_attribute("aria-selected").as_deref() == Some("true"));
    let value = chosen.and_then(|it| it.get_attribute("data-value"));
    value.unwrap_or_default()
}

pub fn count(id: &str) -> usize {
    options(id).len()
}

pub fn set_disabled(id: &str, disabled: bool) {
    part::<HtmlButtonElement>(id, "button").set_disabled(disabled);
}

fn is_open(id: &str) -> bool {
    !part::<HtmlElement>(id, "ul").hidden()
}

fn open(id: &str, open: bool) {
    if is_open(id) == open {
        return;
    }
    part::<HtmlElement>(id, "ul").set_hidden(!open);
    set(&part(id, "button"), "aria-expanded", &open.to_string());
    if open {
        let chosen = value(id);
        let options = options(id);
        let chosen = options
            .iter()
            .find(|it| it.get_attribute("data-value").as_ref() == Some(&chosen));
        if let Some(option) = chosen {
            let _ = option.focus();
        }
    }
}

/// Calls `action` with the value that the user picks. Showing it as chosen is up
/// to that.
pub fn on_choose(id: &'static str, action: impl Fn(String) + 'static) {
    let action = Rc::new(action);
    let pick = move |target: Option<web_sys::EventTarget>| {
        let target = target.and_then(|it| it.dyn_into::<Element>().ok());
        let option = target.and_then(|it| it.closest("li").ok().flatten());
        let value = option.and_then(|it| it.get_attribute("data-value"));
        if let Some(picked) = value {
            open(id, false);
            let _ = part::<HtmlElement>(id, "button").focus();
            if picked != self::value(id) {
                action(picked);
            }
        }
    };
    let click = pick.clone();
    listen(id, "click", move |event: Event| {
        let target = event.target();
        let element = target.clone().and_then(|it| it.dyn_into::<Element>().ok());
        if element.is_some_and(|it| it.closest("button").ok().flatten().is_some()) {
            open(id, !is_open(id));
        } else {
            click(target);
        }
    });
    listen(id, "keydown", move |event: KeyboardEvent| {
        let key = event.key();
        if !is_open(id) {
            if key == "ArrowDown" || key == "ArrowUp" {
                event.prevent_default();
                open(id, true);
            }
            return;
        }
        let options = options(id);
        let focused = crate::dom::document().active_element();
        let at = options.iter().position(|it| focused.as_ref() == Some(it));
        let last = options.len().saturating_sub(1);
        let to = match key.as_str() {
            "ArrowDown" => at.map_or(0, |at| (at + 1).min(last)),
            "ArrowUp" => at.map_or(last, |at| at.saturating_sub(1)),
            "Home" => 0,
            "End" => last,
            "Enter" | " " => {
                event.prevent_default();
                return pick(event.target());
            }
            "Escape" => {
                event.prevent_default();
                open(id, false);
                let _ = part::<HtmlElement>(id, "button").focus();
                return;
            }
            _ => return,
        };
        event.prevent_default();
        if let Some(option) = options.get(to) {
            let _ = option.focus();
        }
    });
    listen(id, "focusout", move |event: FocusEvent| {
        let next = event.related_target();
        let next = next.and_then(|it| it.dyn_into::<Node>().ok());
        if !get::<Element>(id).contains(next.as_ref()) {
            open(id, false);
        }
    });
}
