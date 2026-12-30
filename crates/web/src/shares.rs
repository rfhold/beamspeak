//! What people in voice show each other, above whatever else is in view.

use beamspeak_browser::Pictures;
use beamspeak_core::{LinkPhase, Share, ShareKind, ShareSize, State};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, HtmlVideoElement, MediaStream};

use crate::dom::{create, get, set, set_text};
use crate::page::{append, labelled};

/// What the buttons and pictures are for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Use {
    /// Watches it in full size.
    Enlarge(u32),
    /// No longer watches it.
    Leave(u32),
    /// Fills the screen with it.
    Fill(u32),
    /// Ends what the user shares in this place.
    End(usize),
}

const ACTIONS: [(&str, &str, &str); 4] = [
    ("watch", "play", "Watch"),
    ("fill", "maximize", "Fill the screen"),
    ("leave", "close", "Stop watching"),
    ("end", "close", "Stop sharing"),
];

/// What was clicked, if anything.
pub fn use_of(clicked: &Element) -> Option<Use> {
    let share = clicked.closest("article").ok()??;
    let number = |name| share.get_attribute(name)?.parse().ok();
    if let Some(place) = number("data-place") {
        let button = clicked.closest("[data-action=end]").ok()?;
        return button.map(|_| Use::End(place as usize));
    }
    let number = number("data-share")?;
    let action = clicked.closest("[data-action]").ok()??;
    match &*action.get_attribute("data-action")? {
        "watch" => Some(Use::Enlarge(number)),
        "leave" => Some(Use::Leave(number)),
        "fill" => Some(Use::Fill(number)),
        _ => None,
    }
}

/// Has the browser show this on the whole screen.
pub fn fill(number: u32) {
    if let Some(video) = find(&format!("share-{number}")).and_then(|it| video_of(&it)) {
        // Not every phone can, and then it stays where it is.
        let _ = video.request_fullscreen();
    }
}

/// Shows nothing any more.
pub fn clear() {
    keep(&[]);
}

pub fn show(voice: &State, pictures: &Pictures) {
    let mut wanted = Vec::new();
    if voice.in_voice {
        for (share, _) in voice.shown() {
            let id = format!("share-{}", share.number);
            let element = find(&id).unwrap_or_else(|| draw(&id, "data-share", share.number));
            let stream = pictures.others.get(&share.number);
            let stream = stream.filter(|_| share.watching.is_some());
            let class = match share.watching {
                None => "offer",
                Some(ShareSize::Small) => "small",
                Some(ShareSize::Full) => "full",
            };
            let title = voice.share_title(share);
            let note = match (share.watching, stream) {
                (Some(_), None) => match voice.video.map(|link| link.phase) {
                    Some(LinkPhase::Connecting) => "Connecting to the video relay",
                    Some(LinkPhase::Failed) => "Video connection failed. Trying again",
                    Some(LinkPhase::Connected) => "Video connected. Waiting for the picture",
                    None => "Waiting for the video connection",
                },
                _ => "",
            };
            fill_in(&element, class, share, &title, note, stream);
            wanted.push(element);
        }
        for share in voice.sharing() {
            let place = share.place.unwrap_or_default();
            let id = format!("own-{place}");
            let element = find(&id).unwrap_or_else(|| draw(&id, "data-place", place as u32));
            let title = voice.share_title(share);
            let note = voice.share_audience(share);
            let stream = pictures.own.get(&place);
            fill_in(&element, "own", share, &title, &note, stream);
            wanted.push(element);
        }
    }
    keep(&wanted);
}

/// Shows these and nothing else, without touching those that stay.
fn keep(wanted: &[Element]) {
    let list = get::<HtmlElement>("shares");
    let shown = list.children();
    for index in (0..shown.length()).rev() {
        if let Some(element) = shown.item(index)
            && !wanted.contains(&element)
        {
            if let Some(video) = video_of(&element) {
                video.set_src_object(None);
            }
            element.remove();
        }
    }
    for element in wanted.iter().filter(|it| !it.is_connected()) {
        append(&list, element);
    }
    list.set_hidden(wanted.is_empty());
}

fn find(id: &str) -> Option<Element> {
    crate::dom::document().get_element_by_id(id)
}

fn video_of(share: &Element) -> Option<HtmlVideoElement> {
    share.query_selector("video").ok()??.dyn_into().ok()
}

fn draw(id: &str, attribute: &str, number: u32) -> Element {
    let share = create("article", "");
    set(&share, "id", id);
    set(&share, attribute, &number.to_string());
    let video = create("video", "");
    // Phones would fill the screen with it otherwise.
    set(&video, "playsinline", "");
    set(&video, "autoplay", "");
    append(&share, &video);
    let about = create("footer", "");
    append(&about, &create("i", "icon"));
    let words = create("div", "");
    append(&words, &create("strong", ""));
    append(&words, &create("small", ""));
    append(&about, &words);
    for (action, icon, label) in ACTIONS {
        let button = create(
            "button",
            if action == "watch" {
                "primary"
            } else {
                "quiet"
            },
        );
        set(&button, "data-action", action);
        if action == "watch" {
            append(&button, &labelled("span", "", label));
        } else {
            append(&button, &create("i", &format!("icon {icon}")));
            set(&button, "title", label);
            set(&button, "aria-label", label);
        }
        append(&about, &button);
    }
    append(&share, &about);
    share
}

fn fill_in(
    element: &Element,
    class: &str,
    share: &Share,
    title: &str,
    note: &str,
    stream: Option<&MediaStream>,
) {
    if element.class_name() != class {
        element.set_class_name(class);
    }
    let part = |name: &str| element.query_selector(name).ok().flatten();
    let parts = (part("footer > .icon"), part("strong"), part("small"));
    if let (Some(icon), Some(strong), Some(small)) = parts {
        let kind = match share.kind {
            ShareKind::Camera => "icon camera",
            _ => "icon screen",
        };
        if icon.class_name() != kind {
            icon.set_class_name(kind);
        }
        set_text(&strong, title);
        set_text(&small, note);
    }
    for (action, ..) in ACTIONS {
        let is_offered = match action {
            "watch" => class == "offer",
            "fill" => class == "full",
            "leave" => matches!(class, "full" | "small"),
            _ => class == "own",
        };
        if let Some(button) = part(&format!("button[data-action={action}]")) {
            button
                .unchecked_ref::<HtmlElement>()
                .set_hidden(!is_offered);
        }
    }
    let Some(video) = video_of(element) else {
        return;
    };
    set(&video, "aria-label", title);
    // A click on a small one makes it large.
    match class {
        "small" => set(&video, "data-action", "watch"),
        _ => drop(video.remove_attribute("data-action")),
    }
    video.set_muted(class != "full");
    video.set_hidden(stream.is_none());
    let playing = video.src_object();
    if playing.as_ref() != stream {
        video.set_src_object(stream);
        if stream.is_some() {
            // It plays by itself, which an earlier pause can prevent.
            let _ = video.play();
        }
    }
}
