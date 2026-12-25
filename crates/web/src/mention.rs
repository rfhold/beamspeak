//! Completes the mention that is being typed. The list opens above the message,
//! which keeps the focus.

use beamspeak_core::{State, open_mention};
use web_sys::{Element, HtmlElement, HtmlTextAreaElement};

use crate::dom::{create, get, set};
use crate::page::{append, labelled, person_dots};

const LIST: &str = "mentions";

fn options() -> Vec<Element> {
    let list = get::<Element>(LIST).children();
    (0..list.length()).filter_map(|it| list.item(it)).collect()
}

fn is_chosen(option: &Element) -> bool {
    option.get_attribute("aria-selected").as_deref() == Some("true")
}

/// What is written before the caret.
fn before_caret(input: &HtmlTextAreaElement) -> String {
    let caret = input.selection_start().ok().flatten().unwrap_or(0);
    // Browsers count in UTF-16.
    let text: Vec<u16> = input.value().encode_utf16().take(caret as usize).collect();
    String::from_utf16_lossy(&text)
}

/// Shows whom the user may mean, if they are typing a mention.
pub fn offer(state: &State) {
    let input = get::<HtmlTextAreaElement>("text");
    let text = before_caret(&input);
    let found = open_mention(&text).map(|typed| state.suggest(typed));
    let found = found.unwrap_or_default();
    if found.is_empty() {
        return hide();
    }
    let list = get::<HtmlElement>(LIST);
    list.set_text_content(None);
    for (index, suggestion) in found.iter().enumerate() {
        let option = create("li", "");
        option.set_id(&format!("{LIST}-{index}"));
        set(&option, "role", "option");
        set(&option, "data-handle", &suggestion.handle);
        append(&option, &person_dots(&suggestion.name));
        let handle = format!("@{}", suggestion.handle);
        append(&option, &labelled("strong", "", &handle));
        if suggestion.name != suggestion.handle {
            append(&option, &labelled("small", "", &suggestion.name));
        }
        append(&list, &option);
    }
    list.set_hidden(false);
    choose(0);
}

pub fn hide() {
    get::<HtmlElement>(LIST).set_hidden(true);
    let input = get::<Element>("text");
    let _ = input.remove_attribute("aria-activedescendant");
}

pub fn is_open() -> bool {
    !get::<HtmlElement>(LIST).hidden()
}

fn choose(chosen: usize) {
    for (index, option) in options().iter().enumerate() {
        set(option, "aria-selected", &(index == chosen).to_string());
        if index == chosen {
            set(&get("text"), "aria-activedescendant", &option.id());
        }
    }
}

/// Chooses the next one, or the one before, going around.
pub fn turn(forward: bool) {
    let options = options();
    let at = options.iter().position(is_chosen).unwrap_or(0);
    let step = if forward { 1 } else { options.len() - 1 };
    choose((at + step) % options.len());
}

/// Writes this one, or else the chosen one, in place of what was typed.
pub fn complete(option: Option<&Element>) {
    let options = options();
    let option = option.or_else(|| options.iter().find(|it| is_chosen(it)));
    let handle = option.and_then(|it| it.get_attribute("data-handle"));
    let input = get::<HtmlTextAreaElement>("text");
    let before = before_caret(&input);
    if let (Some(handle), Some(typed)) = (handle, open_mention(&before)) {
        let kept = &before[..before.len() - typed.len()];
        let start = format!("{kept}{handle} ");
        let value = input.value();
        // The caret is never inside a character.
        let after = value.get(before.len()..).unwrap_or_default();
        input.set_value(&format!("{start}{}", after.trim_start_matches(' ')));
        let caret = start.encode_utf16().count() as u32;
        let _ = input.set_selection_range(caret, caret);
    }
    hide();
}
