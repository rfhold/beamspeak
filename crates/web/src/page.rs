//! What is on the page. Everything from other people is inserted as text,
//! never as markup.

use std::collections::HashMap;

use beamspeak_browser::default_server;
use beamspeak_core::{Chat, Entry, LinkPhase, MAX_TEXT_BYTES, Member, State, Status, name_hue};
use wasm_bindgen::prelude::*;
use web_sys::{
    Element, HtmlButtonElement, HtmlElement, HtmlInputElement, HtmlOptionElement,
    HtmlSelectElement, HtmlTextAreaElement,
};

use crate::dom::{create, get, listen, set, set_text};
use crate::markdown;

const MAX_ROWS: u32 = 10_000;

pub struct Page {
    channels: Vec<String>,
    logs: HashMap<String, Log>,
    /// Who is listed.
    people: Vec<(&'static str, Vec<Member>)>,
    /// What is shown now. Absent until the user connects.
    state: Option<State>,
}

/// What was said in one channel.
struct Log {
    scroller: Element,
    rows: Element,
    last: Option<Entry>,
}

impl Page {
    /// Lets the user begin.
    pub fn new() -> Self {
        let server = get::<HtmlInputElement>("server");
        // Browsers may restore the previous address on reload.
        if server.value().is_empty() {
            server.set_value(&default_server());
        }
        get::<HtmlButtonElement>("enter").set_disabled(false);
        focus("server");
        Self {
            channels: ["lobby", "general", "music"].map(Into::into).into(),
            logs: HashMap::new(),
            people: Vec::new(),
            state: None,
        }
    }

    pub fn first_channel(&self) -> String {
        self.channels[0].clone()
    }

    pub fn open(&mut self, server: &str) {
        self.logs.clear();
        get::<Element>("logs").set_text_content(None);
        let host = server.split("://").last().unwrap_or_default();
        get::<Element>("host").set_text_content(Some(host));
        self.reveal(true);
        focus("text");
    }

    /// Goes back to the first screen, explaining the problem if there was one.
    pub fn close(&mut self, problem: &str) {
        self.state = None;
        get::<Element>("problem").set_text_content(Some(problem));
        self.reveal(false);
        focus("server");
    }

    fn reveal(&self, connected: bool) {
        get::<HtmlElement>("welcome").set_hidden(connected);
        get::<HtmlElement>("window").set_hidden(!connected);
    }

    /// Makes sure that a channel is listed.
    pub fn list_channel(&mut self, name: &str) {
        if !self.channels.iter().any(|channel| channel == name) {
            self.channels.push(name.into());
        }
    }

    /// Whether nothing has been shown yet.
    pub fn is_blank(&self) -> bool {
        self.state.is_none()
    }

    pub fn show(&mut self, state: &State) {
        let old = self.state.replace(state.clone());
        if old.is_none_or(|old| old.channel != state.channel) {
            self.show_channel(&state.channel);
        }
        let status = get::<Element>("status");
        status.set_class_name(match state.status {
            Status::Online => "online",
            Status::Refused(_) => "refused",
            Status::Connecting | Status::Offline(_) => "",
        });
        set_text(&status, state.status.label());
        let trouble = state.status.trouble();
        get::<HtmlElement>("trouble").set_hidden(trouble.is_none());
        set_text(&get("trouble"), &trouble.unwrap_or_default());
        set_text(&get("count"), &state.head_count());
        self.show_people(state);
        self.show_controls(state);
        show_captions(state);
        self.check_message();
    }

    fn show_channel(&mut self, name: &str) {
        let list = get::<Element>("channels");
        list.set_text_content(None);
        for channel in &self.channels {
            let button = create("button", "");
            set(&button, "data-channel", channel);
            if channel == name {
                set(&button, "aria-current", "true");
            }
            append(&button, &create("i", "icon hash"));
            append(&button, &labelled("span", "", channel));
            let item = create("li", "");
            append(&item, &button);
            append(&list, &item);
        }
        set_text(&get("title"), name);
        get::<HtmlTextAreaElement>("text").set_placeholder(&format!("Message #{name}"));
        self.log(name);
        for (channel, log) in &self.logs {
            let _ = log
                .scroller
                .toggle_attribute_with_force("hidden", channel != name);
        }
        get::<HtmlElement>("latest").set_hidden(true);
    }

    fn show_people(&mut self, state: &State) {
        let mut groups = state.groups();
        for member in groups.iter_mut().flat_map(|(_, members)| members) {
            // Shown elsewhere, and changes often.
            member.remark = None;
        }
        if self.people == groups {
            return;
        }
        self.people = groups;
        let people = get::<Element>("people");
        people.set_text_content(None);
        for (name, members) in &self.people {
            let heading = format!("{name} \u{b7} {}", members.len());
            append(&people, &labelled("h2", "", &heading));
            let list = create("ul", "");
            for member in members {
                append(&list, &person(member));
            }
            append(&people, &list);
        }
    }

    fn show_controls(&self, state: &State) {
        let me = get::<Element>("me");
        me.set_text_content(None);
        append(&me, &avatar(&state.me()));
        set_text(&get("name"), &state.name);
        set_text(&get("audio"), &state.voice_summary());

        let voice = get::<HtmlButtonElement>("voice");
        voice.set_disabled(!state.in_voice && !state.is_online());
        if state.in_voice {
            label_button(&voice, "danger", "hang-up", "Leave");
        } else {
            label_button(&voice, "primary", "voice", "Join voice");
        }
        let mute = get::<HtmlButtonElement>("mute");
        mute.set_hidden(!state.in_voice);
        set(&mute, "aria-pressed", &state.muted.to_string());
        if state.muted {
            label_button(&mute, "", "mic-off", "Unmute");
        } else {
            label_button(&mute, "", "mic", "Mute");
        }
        let microphone = get::<HtmlSelectElement>("microphone");
        microphone.set_hidden(!state.in_voice || microphone.length() < 2);
    }

    fn log(&mut self, channel: &str) -> &mut Log {
        self.logs.entry(channel.into()).or_insert_with(Log::new)
    }

    pub fn add_chat(&mut self, chat: Chat) {
        self.log(&chat.channel).add(chat.entry);
    }

    /// Shows whether the message being written can be sent.
    pub fn check_message(&self) -> bool {
        let length = get::<HtmlTextAreaElement>("text").value().trim().len();
        let excess = length.saturating_sub(MAX_TEXT_BYTES);
        let hint = get::<Element>("hint");
        if excess > 0 {
            hint.set_class_name("wrong");
            set_text(&hint, &format!("Too long by {excess} bytes"));
        } else {
            hint.set_class_name("");
            set_text(&hint, "Markdown works. Shift+Enter starts a new line.");
        }
        let online = self.state.as_ref().is_some_and(State::is_online);
        let ready = length > 0 && excess == 0 && online;
        get::<HtmlButtonElement>("send").set_disabled(!ready);
        ready
    }

    /// The message the user wrote, if it can be sent, leaving room for the
    /// next. What cannot be sent stays, so that it can be sent later.
    pub fn take_message(&self) -> Option<String> {
        if !self.check_message() {
            return None;
        }
        let input = get::<HtmlTextAreaElement>("text");
        let text = input.value().trim().to_string();
        input.set_value("");
        self.check_message();
        self.scroll_to_latest();
        Some(text)
    }

    pub fn scroll_to_latest(&self) {
        if let Some(log) = self.state.as_ref().and_then(|s| self.logs.get(&s.channel)) {
            // The column is reversed, so this is its end.
            log.scroller.set_scroll_top(0);
        }
    }
}

impl Log {
    fn new() -> Self {
        let scroller = create("div", "log");
        // Lets the keyboard scroll it.
        set(&scroller, "tabindex", "0");
        set(&scroller, "role", "log");
        set(&scroller, "aria-label", "Messages");
        let rows = create("div", "");
        append(&scroller, &rows);
        append(&get("logs"), &scroller);
        let position = scroller.clone();
        let on_scroll = Closure::<dyn Fn()>::new(move || {
            get::<HtmlElement>("latest").set_hidden(position.scroll_top() > -60);
        });
        // Dropped by the browser along with the element.
        let on_scroll = on_scroll.into_js_value();
        let _ = scroller.add_event_listener_with_callback("scroll", on_scroll.unchecked_ref());
        Self {
            scroller,
            rows,
            last: None,
        }
    }

    fn add(&mut self, entry: Entry) {
        let continues = self.last.as_ref().is_some_and(|last| entry.continues(last));
        append(&self.rows, &row(&entry, !continues));
        self.last = Some(entry);
        if self.rows.child_element_count() > MAX_ROWS
            && let Some(oldest) = self.rows.first_element_child()
        {
            oldest.remove();
        }
    }
}

fn row(entry: &Entry, heading: bool) -> Element {
    let (name, text, timestamp_ms) = match entry {
        Entry::Message {
            name,
            text,
            timestamp_ms,
        } => (name, text, *timestamp_ms),
        Entry::Notice(text) => {
            let row = create("div", "row");
            append(&row, &labelled("p", "notice", text));
            return row;
        }
    };
    let row = create("div", "row");
    if heading {
        row.set_class_name("row heading");
        let member = Member {
            name: name.clone(),
            ..Default::default()
        };
        append(&row, &avatar(&member));
        let author = create("div", "author");
        set_hue(&author, name);
        append(&author, &labelled("strong", "", name));
        append(&author, &labelled("time", "", &time(timestamp_ms)));
        append(&row, &author);
    }
    append(&row, &markdown::draw(text));
    row
}

/// Shows what people say without it going into the chat.
fn show_captions(state: &State) {
    let list = get::<Element>("captions");
    let captions = state.captions();
    // Screen readers would read out all of them again.
    let shown: String = captions
        .iter()
        .map(|(name, remark)| format!("{name} {}", remark.text))
        .collect();
    if list.text_content().as_deref() == Some(&shown) {
        return;
    }
    list.set_text_content(None);
    for (name, remark) in captions {
        let caption = create("p", "");
        let author = labelled("strong", "", name);
        set_hue(&author, name);
        append(&caption, &author);
        append(
            &caption,
            &labelled("span", "", &format!(" {}", remark.text)),
        );
        append(&list, &caption);
    }
}

fn person(member: &Member) -> Element {
    let (class, icon, note) = match member.link_phase() {
        _ if member.speaking => ("speaking", None, "talking"),
        Some(LinkPhase::Connecting) => ("", Some("icon connecting"), "voice is connecting"),
        Some(LinkPhase::Failed) => ("", Some("icon failed"), "no voice connection"),
        Some(LinkPhase::Connected) | None => ("", None, ""),
    };
    let item = create("li", class);
    append(&item, &avatar(member));
    append(&item, &labelled("span", "", &member.name));
    if let Some(icon) = icon {
        let icon = create("i", icon);
        set(&icon, "title", note);
        append(&item, &icon);
    }
    if !note.is_empty() {
        append(&item, &labelled("span", "unseen", &format!(", {note}")));
    }
    item
}

fn avatar(member: &Member) -> Element {
    let class = if member.speaking {
        "avatar speaking"
    } else {
        "avatar"
    };
    let avatar = create("span", class);
    // Drawn by the stylesheet, which keeps them out of copied text.
    let initials: String = member.name.chars().take(2).collect();
    set(&avatar, "data-initials", &initials);
    set(&avatar, "aria-hidden", "true");
    set_hue(&avatar, &member.name);
    avatar
}

fn set_hue(element: &Element, name: &str) {
    let hue = (name_hue(name) * 360.).to_string();
    let element: &HtmlElement = element.unchecked_ref();
    let _ = element.style().set_property("--hue", &hue);
}

fn label_button(button: &Element, class: &str, icon: &str, label: &str) {
    // Replacing it while it is being clicked would lose the click.
    if button.text_content().as_deref() == Some(label) {
        return;
    }
    button.set_class_name(class);
    button.set_text_content(None);
    append(button, &create("i", &format!("icon {icon}")));
    append(button, &labelled("span", "", label));
}

fn labelled(tag: &str, class: &str, text: &str) -> Element {
    let element = create(tag, class);
    element.set_text_content(Some(text));
    element
}

fn append(parent: &Element, child: &Element) {
    parent.append_child(child).expect("valid child");
}

pub fn focus(id: &str) {
    let _ = get::<HtmlElement>(id).focus();
}

fn time(timestamp_ms: i64) -> String {
    let date = js_sys::Date::new(&(timestamp_ms as f64).into());
    format!("{:02}:{:02}", date.get_hours(), date.get_minutes())
}

/// Goes to the page with the 3D client.
pub fn visit_tower() {
    let server = get::<HtmlInputElement>("server").value();
    let server = String::from(js_sys::encode_uri_component(server.trim()));
    let location = beamspeak_browser::window().location();
    // Fails only for malformed addresses.
    let _ = location.assign(&format!("tower.html?server={server}"));
}

/// Takes what was entered into a field.
pub fn take(id: &str) -> String {
    let input = get::<HtmlInputElement>(id);
    let value = input.value().trim().to_string();
    input.set_value("");
    value
}

/// The chosen device id. Empty for the default microphone.
pub fn chosen_microphone() -> String {
    get::<HtmlSelectElement>("microphone").value()
}

/// Offers these microphones, given as name and device id.
pub fn list_microphones(microphones: &[(String, String)]) {
    let select = get::<HtmlSelectElement>("microphone");
    let chosen = select.value();
    // The first entry is the default microphone.
    select.set_length(1);
    for (name, id) in microphones {
        if let Ok(option) = HtmlOptionElement::new_with_text_and_value(name, id) {
            append(&select, &option);
        }
    }
    select.set_value(&chosen);
    if select.selected_index() < 0 {
        select.set_selected_index(0);
    }
}

/// Calls `action` when a form is submitted, by button or by key.
pub fn on_submit(id: &str, action: impl Fn() + 'static) {
    listen(id, "submit", move |event: web_sys::Event| {
        event.prevent_default();
        action();
    });
}
