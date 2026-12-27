//! What is on the page. Everything from other people is inserted as text,
//! never as markup.

use std::collections::{HashMap, HashSet, VecDeque};

use beamspeak_browser::{Standing, default_server, window};
use beamspeak_core::{
    Chat, Earlier, Entry, Erase, Keep, Limit, LinkPhase, MAX_TEXT_BYTES, Member, NAME_DOTS, Roster,
    State, Status, clean_alias, hex, is_direct, name_dots, name_hue, parse_hex, parse_server,
};
use beamspeak_tower::{Layout, Site};
use wasm_bindgen::prelude::*;
use web_sys::{
    Element, HtmlButtonElement, HtmlElement, HtmlInputElement, HtmlTextAreaElement, UrlSearchParams,
};

use crate::actions::{self, Action};
use crate::dom::{create, document, get, listen, set, set_text};
use crate::{markdown, mention, menu};

const MAX_ROWS: u32 = 10_000;

pub struct Page {
    /// The URL of the server that the user connected to.
    home: String,
    /// The servers to choose from, and whether the user may change them.
    layout: Layout,
    writable: bool,
    /// The same as a list, the one at home first.
    sites: Vec<Site>,
    /// What else the user entered, by server.
    channels: HashMap<String, Vec<String>>,
    /// By server and channel.
    logs: HashMap<(String, String), Log>,
    /// Servers with messages that the user has not seen.
    unread: HashSet<String>,
    /// What the strip shows.
    strip: Vec<Tile>,
    /// Who is listed.
    people: Vec<(&'static str, Vec<Member>)>,
    /// Whom or what the user looks at the options of.
    matter: Option<Matter>,
    view: View,
    roster: Option<Roster>,
    /// What is shown now. Absent until the user connects.
    state: Option<State>,
    /// The same for where the user is in voice.
    voice: Option<State>,
    /// The private conversation that takes the place of the channel, if any.
    phone: Option<State>,
}

/// What the user looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Chat,
    Members,
    Servers,
}

/// A server in the strip.
#[derive(PartialEq)]
struct Tile {
    url: String,
    name: String,
    current: bool,
    unread: bool,
    voiced: bool,
}

/// Someone, or a message of theirs.
#[derive(Debug, Clone)]
pub struct Matter {
    pub channel: String,
    pub name: String,
    pub user: [u8; 32],
    pub number: u64,
    pub text: String,
}

/// What was said in one channel.
struct Log {
    scroller: Element,
    rows: Element,
    /// Loads older messages.
    earlier: HtmlButtonElement,
    /// What the rows show.
    entries: VecDeque<Entry>,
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
        Self {
            home: String::new(),
            layout: Layout::default(),
            writable: false,
            sites: Vec::new(),
            channels: HashMap::new(),
            logs: HashMap::new(),
            unread: HashSet::new(),
            strip: Vec::new(),
            people: Vec::new(),
            matter: None,
            view: View::Chat,
            roster: None,
            state: None,
            voice: None,
            phone: None,
        }
    }

    /// Begins at the server at `home`.
    pub fn open(&mut self, home: &str) {
        self.logs.clear();
        self.channels.clear();
        self.unread.clear();
        get::<Element>("logs").set_text_content(None);
        self.home = home.into();
        self.set_layout(Layout::default(), false);
        self.turn_to(View::Chat);
        self.reveal(true);
        focus("text");
    }

    /// Takes over which servers there are.
    pub fn set_layout(&mut self, layout: Layout, writable: bool) {
        self.sites = layout.list(&self.home);
        self.layout = layout;
        self.writable = writable;
        self.show_servers();
        if let Some(state) = self.state.clone() {
            self.show_place(&state);
            self.show_managing(&state);
        }
    }

    /// The servers after `change`, which is also given the URL of the home
    /// server. Shows why that is not possible, if so.
    pub fn changed_layout(
        &self,
        change: impl FnOnce(&mut Layout, &str) -> beamspeak_tower::Result<()>,
    ) -> Option<Layout> {
        let mut layout = self.layout.clone();
        let problem = change(&mut layout, &self.home).err();
        let words = problem.as_ref().map(ToString::to_string);
        set_text(&get("servers-problem"), &words.unwrap_or_default());
        problem.is_none().then_some(layout)
    }

    fn site(&self, server: &str) -> Option<&Site> {
        self.sites.iter().find(|site| site.url == server)
    }

    /// Where to begin on this server.
    pub fn lobby(&self, server: &str) -> String {
        let site = self.site(server);
        site.map(|site| site.lobby.clone()).unwrap_or_default()
    }

    /// The server and channel where the user is in voice.
    pub fn talking_at(&self) -> Option<(String, String)> {
        let voice = self.voice.as_ref()?;
        Some((voice.server.clone(), voice.channel.clone()))
    }

    /// Whether that is a private conversation.
    pub fn is_private(&self) -> bool {
        self.phone.is_some()
    }

    /// The server in view.
    pub fn server(&self) -> String {
        let state = self.state.as_ref();
        state.map(|state| state.server.clone()).unwrap_or_default()
    }

    /// Where the messages in view are.
    fn chat(&self) -> Option<&State> {
        self.phone.as_ref().or(self.state.as_ref())
    }

    /// Goes back to the first screen, explaining the problem if there was one.
    pub fn close(&mut self, problem: &str) {
        self.state = None;
        self.phone = None;
        get::<Element>("problem").set_text_content(Some(problem));
        self.reveal(false);
        let options = get::<Element>("options").has_attribute("open");
        focus(if options { "server" } else { "enter" });
    }

    pub fn turn_to(&mut self, view: View) {
        self.view = view;
        let pages = [
            (View::Chat, "chat", "text"),
            (View::Members, "roster", "roster"),
            (View::Servers, "servers", "servers"),
        ];
        for (other, id, _) in pages {
            get::<HtmlElement>(id).set_hidden(other != view);
        }
        for (other, id) in [
            (View::Members, "members"),
            (View::Servers, "manage-servers"),
        ] {
            let current = if other == view { "page" } else { "false" };
            set(&get(id), "aria-current", current);
        }
        set_text(&get("servers-problem"), "");
        if let Some(state) = self.state.clone() {
            self.show_place(&state);
            self.show_directs(&state);
        }
        for (_, _, field) in pages.iter().filter(|(other, ..)| *other == view) {
            focus(field);
        }
    }

    pub fn view(&self) -> View {
        self.view
    }

    fn reveal(&self, connected: bool) {
        let welcome = get::<HtmlElement>("welcome");
        welcome.set_class_name("");
        welcome.set_hidden(connected);
        get::<HtmlElement>("window").set_hidden(!connected);
    }

    /// Makes sure that a channel is listed.
    pub fn list_channel(&mut self, name: &str) {
        let Some(server) = self.state.as_ref().map(|state| state.server.clone()) else {
            return;
        };
        if !self
            .channels_of(&server)
            .iter()
            .any(|channel| channel == name)
        {
            let channels = self.channels.entry(server).or_default();
            channels.push(name.into());
        }
    }

    fn channels_of(&self, server: &str) -> Vec<String> {
        let known = self.site(server).into_iter().flat_map(Site::channels);
        let added = self.channels.get(server).into_iter().flatten();
        known.chain(added).cloned().collect()
    }

    /// Whether nothing has been shown yet.
    pub fn is_blank(&self) -> bool {
        self.state.is_none()
    }

    pub fn show(&mut self, state: &State, voice: &State, phone: Option<&State>) {
        let chat = phone.unwrap_or(state);
        if self.chat().is_none_or(|old| old.keep != chat.keep) {
            show_keep(chat.keep);
        }
        let old = self.state.replace(state.clone());
        let old_phone = std::mem::replace(&mut self.phone, phone.cloned());
        let scope = |phone: Option<&State>| phone.map(|it| it.channel.clone());
        let same_phone = scope(old_phone.as_ref()) == scope(phone);
        let same_directs = old.as_ref().is_some_and(|old| {
            (&old.directs, old.has_directs) == (&state.directs, state.has_directs)
        });
        if !same_phone || !same_directs {
            self.show_directs(state);
        }
        self.voice = Some(voice.clone());
        for channel in &state.mentioned {
            self.list_channel(channel);
        }
        let is_same = |old: State| {
            (&old.server, &old.channel, &old.mentioned)
                == (&state.server, &state.channel, &state.mentioned)
        };
        if !(old.is_some_and(is_same) && same_phone) {
            // It may be one that the server's owner removed from the list.
            self.list_channel(&state.channel);
            self.show_place(state);
        } else {
            self.show_strip(state);
        }
        self.log((chat.server.clone(), chat.channel.clone()))
            .offer_earlier(chat.earlier);
        // Its people may become known later.
        if let Some(phone) = phone {
            show_title(&phone.title(), true);
        }
        let status = get::<Element>("status");
        status.set_class_name(match state.status {
            Status::Online => "online",
            Status::Refused(_) => "refused",
            Status::Connecting | Status::Offline(_) => "busy",
            Status::SignIn(_) => "",
        });
        set_text(&status, state.status.label());
        let status = match state.status.trouble() {
            Some(_) => &state.status,
            None => &chat.status,
        };
        let trouble = status.trouble();
        let notice = get::<HtmlElement>("notice");
        notice.set_hidden(trouble.is_none());
        notice.set_class_name(match status {
            Status::Refused(_) => "refused",
            // Often over at once.
            Status::Offline(_) => "late",
            _ => "",
        });
        let sign_in = matches!(state.status, Status::SignIn(_));
        get::<HtmlElement>("sign-in").set_hidden(!sign_in);
        get::<HtmlElement>("redeem").set_hidden(!state.needs_invite);
        set_text(&get("trouble"), &trouble.unwrap_or_default());
        let count = phone.map_or_else(|| state.head_count(), |it| it.privacy().into());
        set_text(&get("count"), &count);
        self.show_people(chat);
        self.show_controls(state, voice);
        show_call(state, voice, phone);
        self.show_managing(state);
        show_invite(state);
        self.show_roster(state);
        show_captions(chat);
        self.check_message();
    }

    fn show_place(&mut self, state: &State) {
        let (server, name) = (&state.server, &state.channel);
        let host = get::<Element>("host");
        let known = self.site(server).map(|site| site.name.clone());
        set_text(&host, &known.unwrap_or_default());
        set(&host, "title", server);
        self.unread.remove(server);
        self.show_strip(state);
        let list = get::<Element>("channels");
        list.set_text_content(None);
        for channel in &self.channels_of(server) {
            let button = create("button", "");
            set(&button, "data-channel", channel);
            if channel == name && self.view == View::Chat && self.phone.is_none() {
                set(&button, "aria-current", "true");
            }
            append(&button, &create("i", "icon hash"));
            append(&button, &labelled("span", "", channel));
            if state.mentioned.contains(channel) {
                let mark = create("i", "mark");
                set(&mark, "title", "Someone mentioned you");
                append(&button, &mark);
                append(
                    &button,
                    &labelled("span", "unseen", ", someone mentioned you"),
                );
            }
            let item = create("li", "");
            append(&item, &button);
            append(&list, &item);
        }
        mention::hide();
        let chat = self.phone.as_ref().unwrap_or(state);
        show_title(&chat.title(), self.phone.is_some());
        let shown = (chat.server.clone(), chat.channel.clone());
        self.log(shown.clone());
        for (place, log) in &self.logs {
            let _ = log
                .scroller
                .toggle_attribute_with_force("hidden", *place != shown);
        }
        get::<HtmlElement>("latest").set_hidden(true);
    }

    /// The user's private conversations, and a way to begin one.
    fn show_directs(&self, state: &State) {
        get::<HtmlElement>("private").set_hidden(!state.has_directs);
        let shown = self.phone.as_ref().filter(|_| self.view == View::Chat);
        let list = get::<Element>("directs");
        list.set_text_content(None);
        for (scope, direct) in state.listed_directs() {
            let name = direct.name();
            let button = create("button", "");
            set(&button, "data-scope", scope);
            set(&button, "title", &name);
            if shown.is_some_and(|phone| phone.channel == *scope) {
                set(&button, "aria-current", "true");
            }
            append(&button, &person_dots(&name));
            append(&button, &labelled("span", "", &name));
            let note = if !direct.talking.is_empty() {
                append(&button, &create("i", "levels"));
                ", in a call"
            } else if direct.is_unread() {
                button.set_class_name("unread");
                append(&button, &create("i", "pip"));
                ", new messages"
            } else {
                ""
            };
            if !note.is_empty() {
                append(&button, &labelled("span", "unseen", note));
            }
            let item = create("li", "");
            append(&item, &button);
            append(&list, &item);
        }
    }

    /// The servers to choose from, if there is a choice.
    fn show_strip(&mut self, state: &State) {
        let voice = self.voice.as_ref().filter(|voice| voice.in_voice);
        let tiles = self.sites.iter().map(|site| Tile {
            url: site.url.clone(),
            name: site.name.clone(),
            current: site.url == state.server,
            unread: self.unread.contains(&site.url),
            voiced: voice.is_some_and(|voice| voice.server == site.url),
        });
        let tiles: Vec<_> = tiles.collect();
        if self.strip == tiles {
            return;
        }
        let strip = get::<HtmlElement>("strip");
        strip.set_hidden(tiles.len() < 2);
        strip.set_text_content(None);
        for tile in &tiles {
            let classes = [(tile.unread, "unread"), (tile.voiced, "voiced")];
            let classes = classes
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, class)| *class);
            let button = create("button", &classes.collect::<Vec<_>>().join(" "));
            set(&button, "data-server", &tile.url);
            set(&button, "title", &tile.name);
            let mut label = tile.name.clone();
            if tile.unread {
                label += ", new messages";
            }
            if tile.voiced {
                label += ", you are in voice there";
            }
            set(&button, "aria-label", &label);
            if tile.current {
                set(&button, "aria-current", "true");
            }
            append(&button, &avatar(&named(&tile.name)));
            append(&strip, &button);
        }
        self.strip = tiles;
    }

    /// The page where owners choose the servers.
    fn show_servers(&self) {
        let lists = get::<Element>("server-list");
        lists.set_text_content(None);
        let list = create("ul", "plate");
        let count = self.sites.len();
        for (index, site) in self.sites.iter().enumerate() {
            let is_home = index == 0;
            let note = if is_home { "This server" } else { &site.url };
            let row = entry(&site.name, note);
            row.insert_before(&avatar(&named(&site.name)), row.first_child().as_ref())
                .expect("valid child");
            let button = |action: &str, label: &str, icon: Option<&str>, class: &str| {
                let button = match icon {
                    Some(icon) => {
                        let button = create("button", class);
                        append(&button, &create("i", icon));
                        button
                    }
                    None => labelled("button", class, label),
                };
                set(&button, "data-action", action);
                set(&button, "data-server", &site.url);
                set(&button, "data-name", &site.name);
                set(&button, "title", label);
                set(&button, "aria-label", &format!("{label} {}", site.name));
                append(&row, &button);
            };
            if index > 1 {
                button("earlier", "Move up", Some("icon up"), "");
            }
            if !is_home && index + 1 < count {
                button("later", "Move down", Some("icon down"), "");
            }
            // The one at home may have no place in the tower.
            if self.layout.urls().contains(&site.url) {
                button("rename", "Rename", None, "");
            }
            if !is_home {
                button("remove", "Remove", None, "danger");
            }
            append(&list, &row);
        }
        append(
            &lists,
            &labelled("h2", "", &format!("Servers \u{b7} {count}")),
        );
        append(&lists, &list);
    }

    /// Leads owners to what they manage.
    fn show_managing(&self, state: &State) {
        let members = state.can_invite && state.is_admitted();
        let servers = self.writable && state.server == self.home && state.is_admitted();
        get::<HtmlElement>("members").set_hidden(!members);
        get::<HtmlElement>("manage-servers").set_hidden(!servers);
        let account = !state.accounts.is_empty() && !state.handle.is_empty();
        let link = get::<HtmlElement>("account");
        link.set_hidden(!account);
        set(&link, "href", &format!("{}/", state.accounts));
        get::<HtmlElement>("managing").set_hidden(!members && !servers && !account);
    }

    fn show_people(&mut self, state: &State) {
        let mut groups = state.groups();
        for member in groups.iter_mut().flat_map(|(_, members)| members) {
            // Shown elsewhere, and changes often.
            member.remark = None;
        }
        // Those who are here have their place already.
        let here = |user: &[u8; 32]| {
            let mut members = groups.iter().flat_map(|(_, members)| members);
            members.any(|it| it.user == *user)
        };
        let away = state.blocked.iter().filter(|(user, _)| !here(user));
        let away = away.map(|(user, handle)| Member {
            name: match handle.is_empty() {
                true => hex(&user[..4]),
                false => handle.clone(),
            },
            user: *user,
            blocked: true,
            ..Default::default()
        });
        let away: Vec<_> = away.collect();
        if !away.is_empty() {
            groups.push(("Blocked", away));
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
                let item = person(member);
                let is_other = !member.handle.is_empty() && member.handle != state.handle;
                let reachable = is_other && state.has_directs && !member.blocked;
                if reachable && !is_direct(&state.channel) {
                    let button = create("button", "");
                    set(&button, "data-handle", &member.handle);
                    set(&button, "title", "Write in private");
                    let label = format!("Write to {} in private", member.name);
                    set(&button, "aria-label", &label);
                    append(&button, &create("i", "icon message"));
                    append(&item, &button);
                }
                if state.is_other(&member.user) {
                    let button = actions::button(&format!("Options for {}", member.name));
                    set(&button, "data-user", &hex(&member.user));
                    set(&button, "data-name", &member.name);
                    append(&item, &button);
                }
                append(&list, &item);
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
            let you = if person.is_me { " (you)" } else { "" };
            let row = entry(&format!("{}{you}", person.name), person.note());
            row.insert_before(&avatar(&named(&person.name)), row.first_child().as_ref())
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
        let list = section("Open invites", roster.invites.len());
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

    fn show_controls(&self, state: &State, voice: &State) {
        let in_call = is_direct(&voice.channel);
        let in_view = match &self.phone {
            Some(phone) if in_call => phone.channel == voice.channel,
            _ => !in_call,
        };
        let elsewhere = voice.in_voice && !(voice.server == state.server && in_view);
        let me = get::<Element>("me");
        me.set_text_content(None);
        append(&me, &avatar(&voice.me()));
        set_text(&get("name"), &voice.name);
        let audio = get::<Element>("audio");
        set_text(&audio, &voice.voice_summary());
        audio.set_class_name(if voice.is_voice_waiting() { "busy" } else { "" });

        get::<HtmlElement>("return").set_hidden(!elsewhere);
        if elsewhere {
            let name = self.site(&voice.server).map_or("", |site| &site.name);
            if in_call {
                label_button(&get("return"), "", "call", &voice.title());
            } else {
                let place = format!("{name} #{}", voice.channel);
                label_button(&get("return"), "", "voice", &place);
            }
        }
        let here = get::<HtmlButtonElement>("talk-here");
        // A conversation has its own button.
        here.set_hidden(!elsewhere || self.phone.is_some());
        here.set_disabled(!state.is_online());

        let button = get::<HtmlButtonElement>("voice");
        button.set_hidden(!voice.in_voice && self.phone.is_some());
        button.set_disabled(!voice.in_voice && !state.is_online());
        if voice.in_voice {
            label_button(&button, "danger", "hang-up", "Leave");
        } else {
            label_button(&button, "primary", "voice", "Join voice");
        }
        let mute = get::<HtmlButtonElement>("mute");
        mute.set_hidden(!voice.in_voice);
        set(&mute, "aria-pressed", &voice.muted.to_string());
        if voice.muted {
            label_button(&mute, "", "mic-off", "Unmute");
        } else {
            label_button(&mute, "", "mic", "Mute");
        }
        let choice = voice.in_voice && menu::count("microphone") > 1;
        get::<HtmlElement>("microphone").set_hidden(!choice);
    }

    fn log(&mut self, place: (String, String)) -> &mut Log {
        self.logs.entry(place).or_insert_with(Log::new)
    }

    pub fn add_chat(&mut self, chat: Chat) {
        let state = self.state.as_ref();
        if !chat.earlier
            && matches!(chat.entry, Entry::Message { .. })
            && state.is_some_and(|state| state.server != chat.server)
        {
            self.unread.insert(chat.server.clone());
            if let Some(state) = self.state.clone() {
                self.show_strip(&state);
            }
        }
        let log = self.log((chat.server, chat.channel));
        if chat.earlier {
            log.add_earlier(chat.entry);
        } else {
            log.add(chat.entry);
        }
    }

    pub fn erase(&mut self, erase: &Erase) {
        for ((server, channel), log) in &mut self.logs {
            log.erase(|entry| erase.covers(server, channel, entry));
        }
    }

    /// Opens the menu of what this button belongs to.
    pub fn offer_actions(&mut self, button: &Element) {
        let Some(chat) = self.chat().cloned() else {
            return;
        };
        let mut matter = Matter {
            channel: chat.channel.clone(),
            name: button.get_attribute("data-name").unwrap_or_default(),
            user: [0; 32],
            number: 0,
            text: String::new(),
        };
        let mut offered = Vec::new();
        if let Some(user) = button.get_attribute("data-user") {
            let user = parse_hex(&user).and_then(|it| it.try_into().ok());
            matter.user = user.unwrap_or_default();
        } else {
            let log = self.logs.get(&(chat.server.clone(), chat.channel.clone()));
            let Some(entry) = log.and_then(|log| log.entry_of(button)) else {
                return;
            };
            if let Entry::Message {
                name,
                text,
                number,
                user,
                ..
            } = entry
            {
                matter.name.clone_from(name);
                matter.text.clone_from(text);
                matter.number = *number;
                matter.user = *user;
            }
            offered.push(Action::Copy);
            if chat.may_erase(entry) {
                offered.push(Action::Delete);
            }
        }
        if chat.is_other(&matter.user) {
            let blocked = chat.blocked.contains_key(&matter.user);
            offered.push(Action::Report);
            offered.push(if blocked {
                Action::Unblock
            } else {
                Action::Block
            });
        }
        self.matter = Some(matter);
        actions::open(button, &offered);
    }

    pub fn matter(&self) -> Option<Matter> {
        self.matter.clone()
    }

    /// The limit with this label, if the user stands by it. It is not shown
    /// until the server agrees.
    pub fn chosen_limit(&self, label: &str) -> Option<Limit> {
        let state = self.chat()?;
        let keep = state.keep?;
        let mut limits = limits(keep.limit).into_iter();
        let limit = limits.find(|limit| limit.label() == label)?;
        let question = match limit {
            Limit::Nothing => "Delete all messages that were kept here, for everyone?",
            _ => "Delete the messages that are older than that, for everyone?",
        };
        let sure = limit >= keep.limit || window().confirm_with_message(question).unwrap_or(false);
        sure.then_some(limit)
    }

    pub fn offer_mentions(&self) {
        if let Some(state) = self.chat() {
            mention::offer(state);
        }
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
        let online = self.chat().is_some_and(State::is_online);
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
        let place = self
            .chat()
            .map(|it| (it.server.clone(), it.channel.clone()));
        if let Some(log) = place.and_then(|place| self.logs.get(&place)) {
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
        // The column is reversed, so this is above them.
        let earlier: HtmlButtonElement = create("button", "earlier").unchecked_into();
        earlier.set_hidden(true);
        append(&scroller, &earlier);
        let (position, button) = (scroller.clone(), earlier.clone());
        let on_scroll = Closure::<dyn Fn()>::new(move || {
            let above = position.scroll_height() - position.client_height() + position.scroll_top();
            if above < 200 && !button.hidden() {
                button.click();
            }
            get::<HtmlElement>("latest").set_hidden(position.scroll_top() > -60);
        });
        // Dropped by the browser along with the element.
        let on_scroll = on_scroll.into_js_value();
        let _ = scroller.add_event_listener_with_callback("scroll", on_scroll.unchecked_ref());
        Self {
            scroller,
            rows,
            earlier,
            entries: VecDeque::new(),
        }
    }

    /// Lets the user load what was said before all this.
    fn offer_earlier(&self, earlier: Earlier) {
        let full = self.rows.child_element_count() >= MAX_ROWS;
        let was_hidden = self.earlier.hidden();
        self.earlier.set_hidden(full || earlier == Earlier::Nothing);
        if earlier == Earlier::Loading {
            // Keeps its words if it was there, so that nothing jumps.
            if was_hidden {
                self.earlier.set_class_name("earlier first");
                set_text(&self.earlier, "Loading");
            }
        } else {
            self.earlier.set_class_name("earlier");
            set_text(&self.earlier, "Show earlier messages");
        }
        self.earlier.set_disabled(earlier == Earlier::Loading);
    }

    fn add_earlier(&mut self, entry: Entry) {
        let above = row(&entry, true);
        let _ = self.rows.prepend_with_node_1(&above);
        self.entries.push_front(entry);
        // Its author may be named above now.
        self.draw_again(1);
    }

    /// Draws a row whose neighbor above has changed, if there is one.
    fn draw_again(&self, index: usize) {
        let old = self.rows.children().item(index as u32);
        if let (Some(entry), Some(old)) = (self.entries.get(index), old) {
            let above = index.checked_sub(1).and_then(|it| self.entries.get(it));
            let heading = !above.is_some_and(|above| entry.continues(above));
            let _ = old.replace_with_with_node_1(&row(entry, heading));
        }
    }

    fn erase(&mut self, is_erased: impl Fn(&Entry) -> bool) {
        for index in (0..self.entries.len()).rev() {
            if is_erased(&self.entries[index]) {
                self.entries.remove(index);
                if let Some(row) = self.rows.children().item(index as u32) {
                    row.remove();
                }
                self.draw_again(index);
            }
        }
    }

    /// What the row with this button shows.
    fn entry_of(&self, button: &Element) -> Option<&Entry> {
        let mut row = button.closest(".row").ok()??;
        let mut index = 0;
        while let Some(above) = row.previous_element_sibling() {
            row = above;
            index += 1;
        }
        self.entries.get(index)
    }

    fn add(&mut self, entry: Entry) {
        let last = self.entries.back();
        let continues = last.is_some_and(|last| entry.continues(last));
        append(&self.rows, &row(&entry, !continues));
        self.entries.push_back(entry);
        if self.rows.child_element_count() > MAX_ROWS
            && let Some(oldest) = self.rows.first_element_child()
        {
            oldest.remove();
            self.entries.pop_front();
        }
    }
}

/// What to offer in a channel with this limit.
fn limits(current: Limit) -> Vec<Limit> {
    let mut limits = Limit::CHOICES.to_vec();
    if !limits.contains(&current) {
        limits.push(current);
        limits.sort();
    }
    limits
}

/// Everyone sees when messages are kept, and owners can change it.
fn show_keep(keep: Option<Keep>) {
    let writable = keep.is_some_and(|keep| keep.writable);
    let limit = keep.map_or(Limit::Nothing, |keep| keep.limit);
    let kept = get::<HtmlElement>("kept");
    kept.set_hidden(writable || limit == Limit::Nothing);
    set_text(&kept, &limit.label());
    get::<HtmlElement>("keep").set_hidden(!writable);
    menu::set_disabled("keep", !keep.is_some_and(|keep| keep.settled));
    let choices = limits(limit).into_iter().map(|it| (it.label(), it.label()));
    menu::fill("keep", &choices.collect::<Vec<_>>(), &limit.label());
}

fn row(entry: &Entry, heading: bool) -> Element {
    let (name, text, timestamp_ms, mentions) = match entry {
        Entry::Message {
            name,
            text,
            timestamp_ms,
            mentions,
            ..
        } => (name, text, *timestamp_ms, mentions.as_deref()),
        Entry::Notice(text) => {
            let row = create("div", "row");
            append(&row, &labelled("p", "notice", text));
            return row;
        }
    };
    let row = create("div", "row");
    if heading {
        row.set_class_name("row heading");
        append(&row, &avatar(&named(name)));
        let author = create("div", "author");
        set_hue(&author, name);
        append(&author, &labelled("strong", "", name));
        append(&author, &labelled("time", "", &time(timestamp_ms)));
        append(&row, &author);
    }
    if mentions.is_some() {
        let _ = row.class_list().add_1("called");
    }
    append(&row, &markdown::draw(text, mentions));
    append(
        &row,
        &actions::button(&format!("Options for what {name} wrote")),
    );
    row
}

/// Names the channel or conversation in view.
fn show_title(name: &str, private: bool) {
    set_text(&get("title"), name);
    let (icon, mark) = if private {
        ("message", "")
    } else {
        ("hash", "#")
    };
    get::<Element>("kind").set_class_name(&format!("icon {icon}"));
    let words = format!("Message {mark}{name}");
    get::<HtmlTextAreaElement>("text").set_placeholder(&words);
}

/// Lets the user talk in the private conversation in view.
fn show_call(state: &State, voice: &State, phone: Option<&State>) {
    let button = get::<HtmlButtonElement>("call");
    button.set_hidden(!phone.is_some_and(|it| it.can_call() || it.in_voice));
    let Some(phone) = phone else {
        return;
    };
    button.set_disabled(!phone.in_voice && !phone.is_online());
    let direct = state.directs.get(&phone.channel);
    let ringing = direct.is_some_and(|it| !it.talking.is_empty());
    match (phone.in_voice, ringing) {
        (true, _) => label_button(&button, "danger", "hang-up", "Hang up"),
        (false, true) => label_button(&button, "primary", "call", "Join call"),
        (false, false) => label_button(&button, "", "call", "Call"),
    }
    let moves = voice.in_voice && !phone.in_voice;
    let hint = if moves { "Moves your voice here" } else { "F2" };
    set(&button, "title", hint);
}

/// For owners: a link to send to others.
fn show_invite(state: &State) {
    let allowed = state.can_invite && state.is_online();
    get::<HtmlButtonElement>("invite").set_disabled(!allowed);
    get::<HtmlElement>("new-invite").set_hidden(state.invite.is_some());
    get::<HtmlElement>("invitation").set_hidden(state.invite.is_none());
    let link = get::<HtmlInputElement>("link");
    let instructions = state.invite.as_ref().map(|it| it.instructions());
    set_text(&get("instructions"), &instructions.unwrap_or_default());
    let shown = state.invite.as_ref().map_or("", |it| &it.link);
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
    if member.blocked {
        append(&item, &labelled("small", "", "Blocked"));
    }
    item
}

/// Someone or something of which only the name matters.
fn named(name: &str) -> Member {
    Member {
        name: name.into(),
        ..Default::default()
    }
}

/// The dots that go with someone's name.
pub fn person_dots(name: &str) -> Element {
    avatar(&named(name))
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

pub fn labelled(tag: &str, class: &str, text: &str) -> Element {
    let element = create(tag, class);
    element.set_text_content(Some(text));
    element
}

pub fn append(parent: &Element, child: &Element) {
    parent.append_child(child).expect("valid child");
}

pub fn focus(id: &str) {
    let _ = get::<HtmlElement>(id).focus();
}

/// With the date, unless that is today.
fn time(timestamp_ms: i64) -> String {
    let date = js_sys::Date::new(&(timestamp_ms as f64).into());
    let time = format!("{:02}:{:02}", date.get_hours(), date.get_minutes());
    let day = |date: &js_sys::Date| (date.get_full_year(), date.get_month(), date.get_date());
    let (year, month, number) = day(&date);
    if day(&js_sys::Date::new_0()) == (year, month, number) {
        time
    } else {
        format!("{year}-{:02}-{number:02} {time}", month + 1)
    }
}

/// What the user wants to be called.
pub fn alias() -> String {
    clean_alias(&get::<HtmlInputElement>("alias").value())
}

/// Where to go on after signing in.
const FORM: &str = "beamspeak.form";

/// Keeps what was entered, for [`restore_form`].
pub fn save_form() {
    let Ok(Some(storage)) = window().session_storage() else {
        return;
    };
    let _ = storage.set_item(&format!("{FORM}.server"), &value("server"));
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
    if let Some(server) = take("server") {
        get::<HtmlInputElement>("server").set_value(&server);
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

/// Shows the first page, once it is known what to ask there.
pub fn begin() {
    let welcome = get::<Element>("welcome");
    if welcome.class_name().is_empty() {
        return;
    }
    // Hidden fields cannot have the focus.
    welcome.set_class_name("");
    let location = window().location();
    // Elsewhere, the default is only a guess.
    if location.protocol().is_ok_and(|it| it == "https:") {
        let alias = get::<HtmlInputElement>("alias");
        let wanted = !alias.hidden() && alias.value().is_empty();
        focus(if wanted { "alias" } else { "enter" });
    } else {
        show_options();
        focus("server");
    }
}

/// Says where the button leads, given how the user stands with the server.
pub fn show_destination(standing: Option<&Standing>) {
    let (url, invite) = parse_server(&get::<HtmlInputElement>("server").value());
    let host = url.split("://").last().unwrap_or_default();
    let invited = invite.is_some();
    let place = if host.is_empty() { "a server" } else { host };
    let text = match standing {
        Some(Standing::SignedIn(name)) if !name.is_empty() && invited => {
            format!("You are invited to {host}, and signed in as @{name}.")
        }
        Some(Standing::SignedIn(name)) if !name.is_empty() => {
            format!("Connect to {host} as @{name}?")
        }
        Some(Standing::SignedOut(_)) if invited => {
            format!("You are invited to {host}. Sign in or create an account to join.")
        }
        Some(Standing::SignedOut(_)) => {
            format!("Sign in to talk and write with everyone on {host}.")
        }
        _ if invited => format!("You are invited to {host}."),
        _ => format!("Talk and write with everyone on {place}."),
    };
    let action = match standing {
        _ if invited => "Accept invite",
        Some(Standing::SignedOut(_)) => "Sign in",
        _ => "Connect",
    };
    // Accounts have names of their own.
    let named = matches!(
        standing,
        Some(Standing::SignedIn(_) | Standing::SignedOut(_))
    );
    let alias = get::<HtmlElement>("alias");
    let element: &Element = &alias;
    let focused = document().active_element().as_ref() == Some(element);
    alias.set_hidden(named);
    get::<HtmlElement>("alias-label").set_hidden(named);
    if named && focused {
        focus("enter");
    }
    set_text(&get("destination"), &text);
    set_text(&get("enter"), action);
}

/// Goes to the page with the 3D client.
pub fn visit_tower(is_connected: bool) {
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

/// What was entered into a field.
pub fn value(id: &str) -> String {
    get::<HtmlInputElement>(id).value().trim().into()
}

/// The same, making room for more.
pub fn take(id: &str) -> String {
    let value = value(id);
    get::<HtmlInputElement>(id).set_value("");
    value
}

/// For how many people the next invite is. The one after is for one again.
pub fn take_invited() -> u32 {
    let people = value("invited").parse().unwrap_or(1);
    get::<HtmlInputElement>("invited").set_value("1");
    people
}

/// Offers these microphones, given as name and device id.
pub fn list_microphones(microphones: &[(String, String)]) {
    let first = ("Default microphone".into(), String::new());
    let choices: Vec<_> = std::iter::once(first)
        .chain(microphones.iter().cloned())
        .collect();
    menu::fill("microphone", &choices, &menu::value("microphone"));
}

/// Calls `action` when a form is submitted, by button or by key.
pub fn on_submit(id: &str, action: impl Fn() + 'static) {
    listen(id, "submit", move |event: web_sys::Event| {
        event.prevent_default();
        action();
    });
}
