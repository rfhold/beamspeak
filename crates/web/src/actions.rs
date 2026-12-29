//! One menu for the options of whatever its button belongs to.

use std::cell::RefCell;

use beamspeak_browser::window;
use wasm_bindgen::prelude::*;
use web_sys::{Element, Event, FocusEvent, HtmlElement, KeyboardEvent, Node};

use crate::dom::{create, document, get, listen, set};
use crate::page::{append, labelled};

const MENU: &str = "actions";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    Write,
    Ask,
    Accept,
    Withdraw,
    Remove,
    Report,
    Block,
    Unblock,
    Delete,
}

impl Action {
    const ALL: [Self; 11] = [
        Self::Copy,
        Self::Save,
        Self::Write,
        Self::Ask,
        Self::Accept,
        Self::Withdraw,
        Self::Remove,
        Self::Report,
        Self::Block,
        Self::Unblock,
        Self::Delete,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy text",
            Self::Save => "Save files",
            Self::Write => "Write in private",
            Self::Ask => "Ask to be a contact",
            Self::Accept => "Accept as a contact",
            Self::Withdraw => "Take back contact request",
            Self::Remove => "Remove contact",
            Self::Report => "Report",
            Self::Block => "Block",
            Self::Unblock => "Unblock",
            Self::Delete => "Delete",
        }
    }
}

thread_local! {
    /// What opened the menu, to get the focus back.
    static BUTTON: RefCell<Option<HtmlElement>> = const { RefCell::new(None) };
}

/// The button that offers the options of what `label` names.
pub fn button(label: &str) -> Element {
    let button = create("button", "more");
    set(&button, "title", "Options");
    set(&button, "aria-label", label);
    set(&button, "aria-haspopup", "menu");
    append(&button, &create("i", "icon ellipsis"));
    button
}

/// Opens the menu beside this button.
pub fn open(button: &Element, actions: &[Action]) {
    let menu = get::<HtmlElement>(MENU);
    menu.set_text_content(None);
    for action in actions {
        let item = labelled("li", "", action.label());
        set(&item, "role", "menuitem");
        set(&item, "tabindex", "-1");
        append(&menu, &item);
    }
    menu.set_hidden(false);
    let (at, size) = (
        button.get_bounding_client_rect(),
        menu.get_bounding_client_rect(),
    );
    let height = window().inner_height().ok().and_then(|it| it.as_f64());
    let below = at.bottom() + 4.;
    let fits = height.is_none_or(|height| below + size.height() < height);
    let top = if fits {
        below
    } else {
        at.top() - size.height() - 4.
    };
    let place = [("left", at.right() - size.width()), ("top", top)];
    for (side, pixels) in place {
        let value = format!("{}px", pixels.max(4.));
        let _ = menu.style().set_property(side, &value);
    }
    BUTTON.set(button.clone().dyn_into().ok());
    focus(0);
}

fn close() {
    get::<HtmlElement>(MENU).set_hidden(true);
    if let Some(button) = BUTTON.take() {
        let _ = button.focus();
    }
}

fn focus(index: u32) {
    let item = get::<Element>(MENU).children().item(index);
    if let Some(item) = item.and_then(|it| it.dyn_into::<HtmlElement>().ok()) {
        let _ = item.focus();
    }
}

/// Calls `act` with what the user picks.
pub fn on_choose(act: impl Fn(Action) + Clone + 'static) {
    let pick = move |event: &Event| {
        let target = event.target().and_then(|it| it.dyn_into::<Element>().ok());
        let label = target.and_then(|it| it.text_content());
        let mut actions = Action::ALL.into_iter();
        if let Some(action) = actions.find(|it| Some(it.label()) == label.as_deref()) {
            close();
            act(action);
        }
    };
    let click = pick.clone();
    listen(MENU, "click", move |event: Event| click(&event));
    listen(MENU, "keydown", move |event: KeyboardEvent| {
        let items = get::<Element>(MENU).children();
        let focused = document().active_element();
        let at = (0..items.length()).find(|it| items.item(*it) == focused);
        let (at, count) = (at.unwrap_or(0), items.length().max(1));
        match &*event.key() {
            "ArrowDown" => focus((at + 1) % count),
            "ArrowUp" => focus((at + count - 1) % count),
            "Enter" | " " => pick(&event),
            "Escape" | "Tab" => close(),
            _ => return,
        }
        event.prevent_default();
    });
    listen(MENU, "focusout", |event: FocusEvent| {
        let next = event.related_target();
        let next = next.and_then(|it| it.dyn_into::<Node>().ok());
        let menu = get::<HtmlElement>(MENU);
        if !menu.contains(next.as_ref()) {
            menu.set_hidden(true);
        }
    });
}
