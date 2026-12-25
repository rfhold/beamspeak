//! What is on the page. Everything from other people is inserted as text,
//! never as markup.

use std::collections::HashMap;

use beamspeak_browser::{default_server, window};
use beamspeak_core::{
    Chat, Entry, LinkPhase, MAX_TEXT_BYTES, Member, NAME_DOTS, Roster, State, Status, clean_alias,
    hex, name_dots, name_hue, parse_server,
};
use wasm_bindgen::prelude::*;
use web_sys::{
    Element, HtmlButtonElement, HtmlElement, HtmlInputElement, HtmlOptionElement,
    HtmlSelectElement, HtmlTextAreaElement, UrlSearchParams,
};

use crate::dom::{create, document, get, listen, set, set_text};
use crate::markdown;

const MAX_ROWS: u32 = 10_000;

pub struct Page {
    channels: Vec<String>,
    logs: HashMap<String, Log>,
    /// Who is listed.
    people: Vec<(&'static str, Vec<Member>)>,
    /// Whether the user looks at the members of the server, not at a channel.
    managing: bool,
    roster: Option<Roster>,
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
    pub fn new(alias: &str) -> Self {
        get::<HtmlInputElement>("alias").set_value(alias);
        let server = get::<HtmlInputElement>("server");
        let hash = window().location().hash().unwrap_or_default();
        if hash.starts_with("#invite=") {
            server.set_value(&format!("{}/{hash}", default_server()));
            // Keeps the code out of the address bar and the history.
            let _ = window().location().replace("#");
        } else if let Some(address) = asked_for() {
            server.set_value(&address);
        // Browsers may restore the previous address on reload.
        } else if server.value().is_empty() {
            server.set_value(&default_server());
        }
        get::<HtmlButtonElement>("enter").set_disabled(false);
        // Elsewhere, the default is only a guess.
        let is_known = window()
            .location()
            .protocol()
            .is_ok_and(|it| it == "https:");
        if is_known {
            focus(if alias.is_empty() { "alias" } else { "enter" });
        } else {
            show_options();
            focus("server");
        }
        show_destination();
        Self {
            channels: ["lobby", "general", "music"].map(Into::into).into(),
            logs: HashMap::new(),
            people: Vec::new(),
            managing: false,
            roster: None,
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
        let through = get::<HtmlInputElement>("through").value();
        get::<HtmlElement>("visit-3d").set_hidden(!through.trim().is_empty());
        self.manage(false);
        self.reveal(true);
        focus("text");
    }

    /// Goes back to the first screen, explaining the problem if there was one.
    pub fn close(&mut self, problem: &str) {
        self.state = None;
        get::<Element>("problem").set_text_content(Some(problem));
        self.reveal(false);
        let options = get::<Element>("options").has_attribute("open");
        focus(if options { "server" } else { "enter" });
    }

    /// Shows the members of the server instead of the channel, or the channel.
    pub fn manage(&mut self, managing: bool) {
        self.managing = managing;
        get::<HtmlElement>("roster").set_hidden(!managing);
        get::<HtmlElement>("chat").set_hidden(managing);
        let current = if managing { "page" } else { "false" };
        set(&get("members"), "aria-current", current);
        if let Some(state) = &self.state {
            self.show_channel(&state.channel.clone());
        }
        focus(if managing { "roster" } else { "text" });
    }

    pub fn is_managing(&self) -> bool {
        self.managing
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
            Status::Connecting | Status::Offline(_) => "busy",
            Status::SignIn(_) => "",
        });
        set_text(&status, state.status.label());
        let trouble = state.status.trouble();
        let notice = get::<HtmlElement>("notice");
        notice.set_hidden(trouble.is_none());
        let refused = matches!(state.status, Status::Refused(_));
        notice.set_class_name(if refused { "refused" } else { "" });
        let sign_in = matches!(state.status, Status::SignIn(_));
        get::<HtmlElement>("sign-in").set_hidden(!sign_in);
        set_text(&get("trouble"), &trouble.unwrap_or_default());
        set_text(&get("count"), &state.head_count());
        self.show_people(state);
        self.show_controls(state);
        show_invite(state);
        self.show_roster(state);
        show_captions(state);
        self.check_message();
    }

    fn show_channel(&mut self, name: &str) {
        let list = get::<Element>("channels");
        list.set_text_content(None);
        for channel in &self.channels {
            let button = create("button", "");
            set(&button, "data-channel", channel);
            if channel == name && !self.managing {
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

    /// Everyone with access, for owners who look.
    fn show_roster(&mut self, state: &State) {
        let (status, class) = match &state.roster {
            _ if !state.is_online() => ("Not connected", ""),
            None => ("Loading", "busy"),
            Some(_) => ("", ""),
        };
        let line = get::<Element>("roster-status");
        set_text(&line, status);
        line.set_class_name(class);
        if self.roster == state.roster {
            return;
        }
        self.roster.clone_from(&state.roster);
        let lists = get::<Element>("roster-lists");
        lists.set_text_content(None);
        let Some(roster) = &state.roster else {
            return;
        };
        let section = |name: &str, count: usize| {
            let heading = format!("{name} \u{b7} {count}");
            append(&lists, &labelled("h2", "", &heading));
            let list = create("ul", "plate");
            append(&lists, &list);
            list
        };
        let list = section("People with access", roster.people.len());
        for person in &roster.people {
            let member = Member {
                name: person.name.clone(),
                ..Default::default()
            };
            let you = if person.is_me { " (you)" } else { "" };
            let row = entry(&format!("{}{you}", person.name), person.note());
            row.insert_before(&avatar(&member), row.first_child().as_ref())
                .expect("valid child");
            let class = if person.present { "present" } else { "" };
            row.set_class_name(class);
            if !person.is_owner {
                let button = labelled("button", "danger", "Remove");
                set(&button, "data-user", &hex(&person.user));
                set(&button, "data-name", &person.name);
                set(&button, "aria-label", &format!("Remove {}", person.name));
                append(&row, &button);
            }
            append(&list, &row);
        }
        if roster.invites.is_empty() {
            return;
        }
        let list = section("Unused invites", roster.invites.len());
        let now = js_sys::Date::now() as u64;
        for invite in &roster.invites {
            // Enough to find it again in a message.
            let name = invite.code.get(..8).unwrap_or(&invite.code);
            let row = entry(&format!("Invite {name}"), &invite.note(now));
            row.set_class_name(if invite.ends_soon(now) { "ending" } else { "" });
            let copy = labelled("button", "", "Copy link");
            set(&copy, "data-link", &invite.link);
            set(&copy, "aria-label", &format!("Copy link of invite {name}"));
            append(&row, &copy);
            let cancel = labelled("button", "danger", "Cancel");
            set(&cancel, "data-code", &invite.code);
            set(&cancel, "aria-label", &format!("Cancel invite {name}"));
            append(&row, &cancel);
            append(&list, &row);
        }
    }

    fn show_controls(&self, state: &State) {
        let me = get::<Element>("me");
        me.set_text_content(None);
        append(&me, &avatar(&state.me()));
        set_text(&get("name"), &state.name);
        let audio = get::<Element>("audio");
        set_text(&audio, &state.voice_summary());
        audio.set_class_name(if state.is_voice_waiting() { "busy" } else { "" });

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

/// For owners: a link to send to someone.
fn show_invite(state: &State) {
    let allowed = state.can_invite && state.is_online();
    get::<HtmlElement>("managing").set_hidden(!allowed);
    get::<HtmlButtonElement>("invite").set_disabled(!allowed);
    get::<HtmlElement>("invite").set_hidden(state.invite.is_some());
    get::<HtmlElement>("invitation").set_hidden(state.invite.is_none());
    let link = get::<HtmlInputElement>("link");
    let shown = state.invite.as_deref().unwrap_or_default();
    if link.value() != shown {
        link.set_value(shown);
        set_text(&get("copy"), "Copy link");
    }
}

pub fn copy_invite() {
    let link = get::<HtmlInputElement>("link");
    link.select();
    // Otherwise the link is selected now.
    if copy(&link.value()) {
        set_text(&get("copy"), "Copied");
    }
}

/// Whether that is possible, which it is only on https and localhost.
pub fn copy(text: &str) -> bool {
    let clipboard = js_sys::Reflect::get(&window().navigator(), &"clipboard".into());
    let possible = clipboard.is_ok_and(|it| !it.is_undefined());
    if possible {
        let _ = window().navigator().clipboard().write_text(text);
    }
    possible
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

/// A row with a name and what there is to say about it.
fn entry(name: &str, note: &str) -> Element {
    let row = create("li", "");
    let words = create("div", "");
    append(&words, &labelled("strong", "", name));
    append(&words, &labelled("small", "", note));
    append(&row, &words);
    row
}

fn person(member: &Member) -> Element {
    let (class, icon, note) = match member.link_phase() {
        _ if member.speaking => ("speaking", Some("levels"), "talking"),
        Some(LinkPhase::Connecting) => ("", Some("busy"), "voice is connecting"),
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
    set(&avatar, "aria-hidden", "true");
    append(&avatar, &pattern(&member.name));
    set_hue(&avatar, &member.name);
    avatar
}

/// The dots that go with a name.
fn pattern(name: &str) -> Element {
    let create = |tag| {
        let element = document().create_element_ns(Some("http://www.w3.org/2000/svg"), tag);
        element.expect("valid tag")
    };
    let picture = create("svg");
    set(&picture, "viewBox", &format!("0 0 {NAME_DOTS} {NAME_DOTS}"));
    let dots = name_dots(name);
    for (lit, radius, opacity) in [(true, 0.4, "1"), (false, 0.14, "0.35")] {
        let mut path = String::new();
        for (row, dots) in dots.iter().enumerate() {
            for (column, _) in dots.iter().enumerate().filter(|(_, dot)| **dot == lit) {
                let (left, middle) = (column as f32 + 0.5 - radius, row as f32 + 0.5);
                let half = |width| format!("a{radius} {radius} 0 1 0 {width} 0");
                path += &format!("M{left} {middle}");
                path += &(half(2. * radius) + &half(-2. * radius));
            }
        }
        let shape = create("path");
        set(&shape, "d", &path);
        set(&shape, "opacity", opacity);
        append(&picture, &shape);
    }
    picture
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

/// What the user wants to be called.
pub fn alias() -> String {
    clean_alias(&get::<HtmlInputElement>("alias").value())
}

/// Where to go on after signing in.
const FORM: &str = "beamspeak.form";
const FIELDS: [&str; 2] = ["server", "through"];

/// Keeps what was entered, for [`restore_form`].
pub fn save_form() {
    let Ok(Some(storage)) = window().session_storage() else {
        return;
    };
    for id in FIELDS {
        let value = get::<HtmlInputElement>(id).value();
        let _ = storage.set_item(&format!("{FORM}.{id}"), &value);
    }
    let direct = get::<HtmlInputElement>("direct").checked();
    let _ = storage.set_item(&format!("{FORM}.direct"), &direct.to_string());
}

pub fn restore_form() {
    let Ok(Some(storage)) = window().session_storage() else {
        return;
    };
    let take = |id: &str| {
        let name = format!("{FORM}.{id}");
        let value = storage.get_item(&name).ok()?;
        let _ = storage.remove_item(&name);
        value
    };
    for id in FIELDS {
        if let Some(value) = take(id) {
            get::<HtmlInputElement>(id).set_value(&value);
        }
    }
    let direct = take("direct").is_some_and(|direct| direct == "true");
    get::<HtmlInputElement>("direct").set_checked(direct);
}

/// The server that the 3D client sent the user here for.
pub fn asked_for() -> Option<String> {
    let search = window().location().search().ok()?;
    UrlSearchParams::new_with_str(&search).ok()?.get("server")
}

/// Forgets that, so that reloading the page does not connect again.
pub fn forget_asked_for() {
    if let Ok(history) = window().history() {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some("./"));
    }
}

pub fn show_options() {
    set(&get("options"), "open", "");
}

/// Says where the button leads.
pub fn show_destination() {
    let (url, invite) = parse_server(&get::<HtmlInputElement>("server").value());
    let host = url.split("://").last().unwrap_or_default();
    let (text, action) = match (host, invite) {
        ("", _) => (
            "Talk and write with everyone on a server.".into(),
            "Connect",
        ),
        (_, None) => (
            format!("Talk and write with everyone on {host}."),
            "Connect",
        ),
        (_, Some(_)) => (format!("You are invited to {host}."), "Accept invite"),
    };
    set_text(&get("destination"), &text);
    set_text(&get("enter"), action);
}

/// Goes to the page with the 3D client.
pub fn visit_tower(is_connected: bool) {
    if !get::<HtmlInputElement>("through").value().trim().is_empty() {
        let problem =
            "The 3D view cannot go through another server, so it would show your IP address.";
        set_text(&get("problem"), problem);
        return;
    }
    let mut server = get::<HtmlInputElement>("server").value();
    if is_connected {
        // Any invite was used.
        server = parse_server(&server).0;
    }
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
