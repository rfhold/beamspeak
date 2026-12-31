//! Controls alongside the tower. The main session stays in proximity voice.

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

use beamspeak_core::{
    Allowed, Attachment, ContactAction, Earlier, Entry, FileKind, FileState, Inviting, Limit,
    Loaded, NewFile, Preview, Ring, Rules, State, is_direct,
};
#[cfg(not(target_arch = "wasm32"))]
use beamspeak_native::files;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::events::PointerClick;
use bevy::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use bevy::tasks::{IoTaskPool, Task, block_on, poll_once};
#[cfg(not(target_arch = "wasm32"))]
use bevy::window::FileDragAndDrop;

use crate::hud::{Action, button};
use crate::look::{Fonts, PANEL, RAISED, TEXT, YOU};
use crate::phone::{Phone, View};
use crate::pictures::Pictures;
use crate::world::{Client, Tower, Typing};

type User = [u8; 32];
const PAGE_SIZE: usize = 40;

#[derive(Default, Clone, PartialEq)]
enum Page {
    #[default]
    Channels,
    Invite,
    Chat(String),
    Access(String),
    People,
    Media,
    Server,
    Layout,
}

#[derive(Component, Clone, PartialEq)]
enum Do {
    Page(Page),
    #[cfg(target_arch = "wasm32")]
    TextClient,
    #[cfg(target_arch = "wasm32")]
    Attach,
    #[cfg(target_arch = "wasm32")]
    CancelRead,
    #[cfg(not(target_arch = "wasm32"))]
    ListInputs,
    Microphone(String, String),
    Notify(bool),
    Leave,
    #[cfg(not(target_arch = "wasm32"))]
    Paste,
    Copy(String),
    Preview,
    Respond(Preview, bool),
    Ring(Box<Ring>, bool),
    Close,
    Open,
    Create(bool),
    Send(String),
    Cancel(u64, String),
    RemoveFile(usize),
    Get(Box<Attachment>, bool),
    View(Box<Attachment>),
    Hide,
    Stop,
    Earlier(String),
    Offset(usize),
    Keep(String, Limit),
    Erase(String, u64),
    Report(String, Box<Entry>),
    Silence(String, bool),
    Call(String, bool),
    Search,
    Write(String),
    Contact(ContactAction),
    Discover(bool),
    Block(User, String, bool),
    Invite(String, bool),
    CancelInvite(String),
    Dismiss,
    Rules(Rules),
    Policy(Box<Policy>),
    Remove(String),
    Revoke(String, Option<User>),
    Kick(User),
    AddServer,
    RenameServer(String),
    RemoveServer(String),
    Shift(String, bool),
    Confirm(String, Box<Do>),
    Reset,
    Media(Action),
}

#[derive(Clone, PartialEq)]
struct Policy {
    name: String,
    previous: Inviting,
    was_private: bool,
    inviting: Inviting,
    private: bool,
}

impl Policy {
    fn current(&self, state: &State) -> bool {
        if self.name.is_empty() {
            return state.can_manage
                && state
                    .roster
                    .as_ref()
                    .is_some_and(|it| it.inviting == self.previous);
        }
        state.is_owner
            && state.access.as_ref().is_some_and(|it| {
                it.name == self.name
                    && it.private == self.was_private
                    && it.inviting == self.previous
            })
            && state
                .channels
                .iter()
                .any(|it| it.name == self.name && !it.remembered && it.private == self.was_private)
    }
}

#[derive(Resource, Default)]
pub struct Panels {
    pub leaving: bool,
    shown: bool,
    page: Page,
    line: String,
    note: String,
    confirm: Option<(String, Do)>,
    files: Vec<NewFile>,
    #[cfg(not(target_arch = "wasm32"))]
    reading: Vec<Task<Result<NewFile, String>>>,
    #[cfg(target_arch = "wasm32")]
    reading: Vec<tokio::sync::oneshot::Receiver<Result<Vec<NewFile>, String>>>,
    #[cfg(target_arch = "wasm32")]
    browser: crate::start::Browser,
    viewing: Option<Attachment>,
    download: Option<(Attachment, bool)>,
    #[cfg(not(target_arch = "wasm32"))]
    player: files::Player,
    #[cfg(not(target_arch = "wasm32"))]
    inputs: Inputs,
    reset_scroll: bool,
    writing: bool,
    offset: usize,
}

#[cfg(not(target_arch = "wasm32"))]
type Devices = Vec<(String, String)>;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Inputs {
    selected: tokio::sync::watch::Sender<Option<String>>,
    devices: Devices,
    listing: Option<Task<Result<Devices, String>>>,
}

pub fn ordinary(name: &str) -> bool {
    !name.contains("://")
        && beamspeak_core::parse_server(name).1.is_none()
        && channel(name).as_deref() == Some(name)
}

fn channel(line: &str) -> Option<String> {
    let name = line.trim().trim_start_matches('#').trim();
    (!name.is_empty()
        && name.len() <= 128
        && !name.contains(char::is_control)
        && !is_direct(name)
        && !name.starts_with("inbox/")
        && name != beamspeak_tower::CHANNEL)
        .then(|| name.to_owned())
}

impl Panels {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn input_selection(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.inputs.selected.subscribe()
    }

    #[cfg(any(test, not(target_arch = "wasm32")))]
    fn paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() || (*c == '\n' && matches!(self.page, Page::Chat(_))))
            .collect();
        if self.line.len() + clean.len() > beamspeak_core::MAX_TEXT_BYTES {
            self.note = "Too much text to paste.".into();
        } else {
            self.line.push_str(&clean);
            self.note.clear();
        }
    }

    pub fn open(&self) -> bool {
        self.shown
    }

    #[cfg(target_arch = "wasm32")]
    pub fn input(
        &mut self,
        field: &web_sys::HtmlInputElement,
        done: bool,
        client: &Client,
        typing: &mut Typing,
    ) {
        if self.browser.previous.is_none() {
            field.set_placeholder("Type here for chat and settings");
            let _ = field.set_attribute("aria-label", "Chat and settings");
        }
        let value = field.value();
        if self.browser.previous.as_ref() == Some(&self.line) {
            if value.len() <= beamspeak_core::MAX_TEXT_BYTES {
                self.line.clone_from(&value);
                if done {
                    self.submit(client, typing);
                }
            } else {
                self.note = "Too much text.".into();
            }
        }
        if value != self.line {
            field.set_value(&self.line);
        }
        self.browser.previous = Some(self.line.clone());
    }

    pub fn toggle(&mut self, client: &Client, phone: &mut Phone, typing: &mut Typing) {
        if self.shown {
            self.close(client, typing);
            return;
        }
        let page = match &phone.view {
            View::Chat(scope) => Page::Chat(scope.clone()),
            View::List => Page::People,
            View::Away => Page::Channels,
        };
        phone.turn_to(View::Away, typing);
        typing.0 = Some(String::new());
        self.shown = true;
        self.go(page, client);
    }

    pub fn notify(&mut self, scope: &str, phone: &mut Phone, typing: &mut Typing) {
        phone.turn_to(View::Away, typing);
        typing.0 = Some(String::new());
        self.shown = true;
        self.clear();
        self.page = Page::Chat(scope.into());
    }

    fn clear(&mut self) {
        self.line.clear();
        self.note.clear();
        self.confirm = None;
        self.reading.clear();
        self.files.clear();
        self.download = None;
        self.viewing = None;
        #[cfg(target_arch = "wasm32")]
        self.browser.clear();
        self.reset_scroll = true;
        self.writing = false;
        self.offset = 0;
    }

    pub fn dismiss(&mut self, typing: &mut Typing) {
        self.clear();
        self.shown = false;
        typing.0 = None;
    }

    fn close(&mut self, client: &Client, typing: &mut Typing) {
        self.go(Page::Channels, client);
        self.dismiss(typing);
    }

    fn go(&mut self, page: Page, client: &Client) {
        self.clear();
        self.page = page.clone();
        client.0.update(move |c| {
            c.watch_members(match page {
                Page::Server => c.state().can_manage,
                Page::Access(_) => c.state().is_owner,
                _ => false,
            });
            c.watch_channel(match &page {
                Page::Access(name) => Some(name),
                _ => None,
            });
            match page {
                Page::Chat(name) if is_direct(&name) || name.starts_with("inbox/") => {
                    c.show_direct(&name)
                }
                Page::Chat(name) => c.show_channel(&name),
                _ => c.close_direct(),
            }
        });
    }

    pub fn key(&mut self, event: &KeyboardInput, client: &Client, typing: &mut Typing) {
        match &event.logical_key {
            Key::Escape if self.confirm.is_some() => self.confirm = None,
            Key::Escape => self.close(client, typing),
            Key::Enter if !event.repeat && self.confirm.is_none() => {
                self.submit(client, typing);
            }
            Key::Backspace => {
                self.line.pop();
            }
            _ => {
                if let Some(text) = &event.text
                    && self.line.len() + text.len() <= beamspeak_core::MAX_TEXT_BYTES
                {
                    self.line.extend(text.chars().filter(|c| !c.is_control()));
                }
            }
        }
    }

    pub fn submit(&mut self, client: &Client, typing: &mut Typing) {
        if self.confirm.is_some() {
            return;
        }
        let action = match &self.page {
            Page::Channels => Do::Open,
            Page::Invite => Do::Preview,
            Page::Chat(scope) => Do::Send(scope.clone()),
            Page::People => Do::Search,
            _ => return,
        };
        self.act(action, client, typing);
    }

    fn act(&mut self, action: Do, client: &Client, typing: &mut Typing) {
        let text = self.line.trim().to_owned();
        self.confirm = None;
        self.note.clear();
        match action {
            #[cfg(target_arch = "wasm32")]
            Do::TextClient => {
                let state = client.0.state.borrow();
                crate::start::open_text_client(&state.server, state.preview.is_some());
            }
            #[cfg(not(target_arch = "wasm32"))]
            Do::ListInputs => {
                self.inputs.listing = Some(IoTaskPool::get().spawn(async {
                    beamspeak_native::SystemAudio::microphones().map_err(|e| e.to_string())
                }));
            }
            Do::Microphone(name, id) => {
                #[cfg(target_arch = "wasm32")]
                client.0.choose_microphone(id);
                #[cfg(not(target_arch = "wasm32"))]
                self.inputs
                    .selected
                    .send_replace((!id.is_empty()).then_some(id));
                self.note = format!("Microphone: {name}");
            }
            #[cfg(target_arch = "wasm32")]
            Do::Attach => {
                if let Some(state) = client.0.phone.borrow().as_ref()
                    && self.page == Page::Chat(state.channel.clone())
                    && self.reading.is_empty()
                {
                    self.reading
                        .push(crate::start::pick(state.clone(), self.files.len()));
                }
            }
            #[cfg(target_arch = "wasm32")]
            Do::Notify(on) => self.browser.notify(on),
            #[cfg(not(target_arch = "wasm32"))]
            Do::Notify(_) => unreachable!(),
            Do::View(file) => {
                self.viewing = Some(*file);
                self.reset_scroll = true;
            }
            Do::Hide => self.viewing = None,
            #[cfg(target_arch = "wasm32")]
            Do::CancelRead => self.reading.clear(),
            #[cfg(not(target_arch = "wasm32"))]
            Do::Paste => unreachable!(),
            Do::Copy(_) => unreachable!(),
            Do::Preview => {
                client
                    .0
                    .update(move |c| c.preview_home_channel_invite(&text));
                self.go(Page::Channels, client);
            }
            Do::Respond(preview, accept) => client.0.update(move |c| {
                if c.state().preview.as_ref() == Some(&preview) {
                    if accept {
                        c.accept_invite_in_place();
                    } else {
                        c.decline_invite();
                    }
                }
            }),
            Do::Ring(ring, answer) => {
                if answer {
                    self.clear();
                    self.page = Page::Chat(ring.scope.clone());
                }
                client.0.update(move |c| {
                    if c.state().ringing.contains(&ring) {
                        if answer {
                            c.watch_members(false);
                            c.watch_channel(None);
                            c.answer(&ring.server, &ring.scope);
                        } else {
                            c.decline(&ring.server, &ring.scope);
                        }
                    }
                });
            }
            Do::Close => self.close(client, typing),
            Do::Leave => self.leaving = true,
            Do::Page(page) => self.go(page, client),
            Do::Confirm(label, action) => {
                self.confirm = Some((label, *action));
                self.reset_scroll = true;
            }
            Do::Reset | Do::Media(_) => {}
            Do::Open | Do::Create(_) => {
                if text.contains("://") || beamspeak_core::parse_server(&text).1.is_some() {
                    self.note = "Use Preview home channel invite for links.".into();
                    return;
                }
                let Some(name) = channel(&text) else {
                    self.note = "Enter an ordinary channel name (1–128 bytes).".into();
                    return;
                };
                if let Do::Create(private) = action {
                    client.0.update(move |c| c.create_channel(&name, private));
                    self.line.clear();
                } else {
                    self.go(Page::Chat(name), client);
                }
            }
            Do::Send(scope) => {
                if self.page != Page::Chat(scope.clone())
                    || !self.reading.is_empty()
                    || !client
                        .0
                        .phone
                        .borrow()
                        .as_ref()
                        .is_some_and(|s| s.channel == scope && s.is_online() && s.closed.is_none())
                    || (text.is_empty() && self.files.is_empty())
                {
                    return;
                }
                let files = std::mem::take(&mut self.files);
                client.0.update(move |c| c.send_files(&scope, &text, files));
                self.line.clear();
                self.reset_scroll = true;
                self.offset = 0;
            }
            Do::Cancel(id, name) => client.0.update(move |c| c.cancel_sending(&name, id)),
            Do::RemoveFile(i) => {
                if i < self.files.len() {
                    self.files.remove(i);
                }
            }
            Do::Get(file, play) => {
                self.download = Some((*file.clone(), play));
                client.0.update(move |c| c.load_file(&file, &file.content));
            }
            Do::Stop => {
                if let Some((file, _)) = self.download.take() {
                    client
                        .0
                        .update(move |c| c.cancel_file(&file, &file.content));
                }
            }
            Do::Earlier(name) => client.0.update(move |c| {
                if c.phone().is_some_and(|s| s.channel == name) {
                    c.load_earlier_direct();
                }
            }),
            Do::Offset(offset) => {
                self.offset = offset;
                self.reset_scroll = true;
            }
            Do::Keep(name, limit) => client.0.update(move |c| {
                if c.phone().is_some_and(|s| s.channel == name) {
                    c.set_direct_keep(limit);
                }
            }),
            Do::Erase(name, number) => client.0.update(move |c| c.erase(&name, number)),
            Do::Report(name, entry) => {
                if let Entry::Message {
                    user,
                    number,
                    text: body,
                    files,
                    ..
                } = *entry
                {
                    client
                        .0
                        .update(move |c| c.report(&name, user, number, (&body, &files), ""));
                }
            }
            Do::Silence(name, on) => client.0.update(move |c| c.silence(&name, on)),
            Do::Call(name, on) => client.0.update(move |c| {
                if c.phone().is_some_and(|s| s.channel == name) {
                    c.set_call(on);
                }
            }),
            Do::Search => client.0.update(move |c| c.search_people(&text)),
            Do::Write(name) => {
                let names = name
                    .split([',', ' '])
                    .map(|n| n.trim_start_matches('@').to_string())
                    .filter(|n| !n.is_empty())
                    .collect::<Vec<_>>();
                if names.is_empty() {
                    return;
                }
                if self.page != Page::People {
                    self.go(Page::People, client);
                }
                self.writing = true;
                client.0.update(move |c| c.open_direct(&names));
                self.line.clear();
            }
            Do::Contact(change) => client.0.update(move |c| c.contact(change)),
            Do::Discover(on) => client.0.update(move |c| c.set_discoverable(on)),
            Do::Block(user, name, on) => client.0.update(move |c| c.block(user, &name, on)),
            Do::Invite(name, history) => {
                let Ok(people) = (if text.is_empty() { "1" } else { &text }).parse::<u32>() else {
                    self.note = "Enter the number of people to invite.".into();
                    return;
                };
                client
                    .0
                    .update(move |c| c.create_invite(people, &name, history));
            }
            Do::CancelInvite(code) => client.0.update(move |c| c.cancel_invite(&code)),
            Do::Dismiss => client.0.update(|c| c.dismiss_invite()),
            Do::Rules(rules) => client.0.update(move |c| c.set_rules(rules)),
            Do::Policy(change) => client.0.update(move |c| {
                if !change.current(c.state()) {
                    return;
                }
                if change.name.is_empty() {
                    c.set_inviting(&change.inviting);
                } else {
                    c.set_channel(&change.name, change.private, &change.inviting);
                }
            }),
            Do::Remove(name) => {
                client.0.update(move |c| c.remove_channel(&name));
                self.go(Page::Channels, client);
            }
            Do::Revoke(name, user) => client.0.update(move |c| c.revoke(&name, user)),
            Do::Kick(user) => client.0.update(move |c| c.remove_member(user)),
            Do::AddServer | Do::RenameServer(_) | Do::RemoveServer(_) | Do::Shift(..) => {}
        }
    }

    fn click(&mut self, action: Do, client: &Client, typing: &mut Typing, tower: &Tower) {
        if !matches!(
            action,
            Do::AddServer | Do::RenameServer(_) | Do::RemoveServer(_) | Do::Shift(..)
        ) {
            return self.act(action, client, typing);
        }
        self.confirm = None;
        if self.page != Page::Layout || !tower.writable {
            return;
        }
        let mut layout = tower.layout.clone();
        let result = match action {
            Do::AddServer => layout.add("", self.line.trim()),
            Do::RenameServer(url) => layout.rename(&url, &self.line),
            Do::RemoveServer(url) => layout.remove(&url),
            Do::Shift(url, later) => {
                layout.shift(&url, &client.0.state.borrow().server, later);
                Ok(())
            }
            _ => unreachable!(),
        };
        match result {
            Ok(()) => {
                if tower.layout != layout {
                    tower.rearrange(client, &layout);
                }
                self.clear();
            }
            Err(why) => self.note = why.to_string(),
        }
    }

    pub fn loaded(&mut self, loaded: &Loaded) {
        let Some((file, play)) = &self.download else {
            return;
        };
        if loaded.id != file.content.id {
            return;
        }
        self.note = match &loaded.state {
            FileState::Loading(percent) => {
                self.note = format!("Loading {}: {percent}%", file.name);
                return;
            }
            FileState::Gone => "File unavailable.".into(),
            #[cfg(target_arch = "wasm32")]
            FileState::Here(bytes) => crate::start::open_file(file, bytes, *play),
            #[cfg(not(target_arch = "wasm32"))]
            FileState::Here(bytes) if *play => self
                .player
                .play(file, bytes)
                .map_or_else(|e| e.to_string(), |_| String::new()),
            #[cfg(not(target_arch = "wasm32"))]
            FileState::Here(bytes) => {
                let path = files::free_path(&files::download_folder(), &file.name, &default());
                files::save(&path, bytes)
                    .map_or_else(|e| e.to_string(), |_| format!("Saved {}", path.display()))
            }
        };
        self.download = None;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn attach(&mut self, path: PathBuf, state: State) {
        if self.files.len() + self.reading.len() >= beamspeak_core::MAX_FILES {
            self.note = "Too many files in this message.".into();
            return;
        }
        self.reading.push(IoTaskPool::get().spawn(async move {
            let (name, size) = files::look(&path)?;
            state.check_file(&name, size)?;
            files::read(&path)
        }));
    }
}

#[derive(Default, PartialEq)]
struct Rows(Vec<(String, Option<Do>)>);

impl Rows {
    fn calls(&mut self, state: &State) {
        for ring in &state.ringing {
            self.label(ring.title());
            self.key(
                if state.in_voice {
                    "Answer · tower mic remains live"
                } else {
                    "Answer"
                },
                Do::Ring(Box::new(ring.clone()), true),
            );
            self.key("Decline", Do::Ring(Box::new(ring.clone()), false));
        }
    }

    fn label(&mut self, label: impl Into<String>) {
        self.0.push((label.into(), None));
    }
    fn key(&mut self, label: impl Into<String>, action: Do) {
        self.0.push((label.into(), Some(action)));
    }
    fn confirm(&mut self, label: impl Into<String>, action: Do) {
        let label = label.into();
        self.key(label.clone(), Do::Confirm(label, Box::new(action)));
    }

    fn channels(&mut self, state: &State) {
        #[cfg(target_arch = "wasm32")]
        self.key("Open text client", Do::TextClient);
        if let Some(preview) = &state.preview {
            self.label(preview.title());
            self.label(preview.explain());
            if state.is_online() {
                self.key(
                    "Accept · open later from Channels",
                    Do::Respond(preview.clone(), true),
                );
            }
            self.key("Decline", Do::Respond(preview.clone(), false));
        } else if state.is_online() {
            self.key("Preview home channel invite", Do::Page(Page::Invite));
        }
        self.label("Enter a name to read quietly. Creating a channel lists it and its retained history for everyone allowed in.");
        if state.is_admitted() && !state.is_guest {
            self.key("Open by name", Do::Open);
            if state.is_online() && state.is_owner && state.can_create_channel {
                self.key("Create for members", Do::Create(false));
                self.key("Create private channel", Do::Create(true));
            }
        }
        for it in &state.channels {
            let name = &it.name;
            if channel(name).is_none() {
                continue;
            }
            let kind = if it.remembered {
                " · remembered"
            } else if it.private {
                " · private"
            } else {
                ""
            };
            let news = if state.mentioned.contains(name) {
                " · mentioned"
            } else {
                ""
            };
            self.key(
                format!("#{name}{kind}{news}"),
                Do::Page(Page::Chat(name.clone())),
            );
            if !it.remembered && (state.is_owner || it.can_invite || it.granted) {
                self.key(
                    format!("Access to #{name}"),
                    Do::Page(Page::Access(name.clone())),
                );
            }
        }
        for name in &state.mentioned {
            if !state.channels.iter().any(|it| it.name == *name) && channel(name).is_some() {
                self.key(
                    format!("#{name} · mentioned"),
                    Do::Page(Page::Chat(name.clone())),
                );
            }
        }
    }

    fn chat(&mut self, state: &State, host: &State, phone: &Phone, panels: &Panels) {
        let scope = &state.channel;
        self.label(format!("{}   {}", state.title(), state.privacy()));
        if let Some(why) = state.status.trouble() {
            self.label(why);
        }
        if let Some(why) = &state.closed {
            self.label(why);
        }
        if state.can_call() {
            self.key(
                if state.in_voice {
                    "End call"
                } else if host.in_voice {
                    "Call · tower mic remains live"
                } else {
                    "Call"
                },
                Do::Call(scope.clone(), !state.in_voice),
            );
        }
        let silent = host.silenced.contains(scope);
        self.key(
            if silent {
                "Enable alerts"
            } else {
                "Silence alerts"
            },
            Do::Silence(scope.clone(), !silent),
        );
        if state.is_online() && state.closed.is_none() {
            if state.file_limit > 0 {
                #[cfg(not(target_arch = "wasm32"))]
                self.label("Drop files here, then press Enter to send.");
                #[cfg(target_arch = "wasm32")]
                self.key("Attach files", Do::Attach);
            }
            for (index, file) in panels.files.iter().enumerate() {
                self.key(format!("Remove {}", file.name), Do::RemoveFile(index));
            }
            if panels.reading.is_empty() {
                self.key("Send", Do::Send(scope.clone()));
            } else {
                self.label("Reading files…");
                #[cfg(target_arch = "wasm32")]
                self.key("Cancel selection", Do::CancelRead);
            }
            for file in &state.sending {
                self.key(
                    format!("Cancel {} · {}%", file.name, file.percent),
                    Do::Cancel(file.id, scope.clone()),
                );
            }
        }
        if panels.download.is_some() {
            self.key("Cancel download", Do::Stop);
        }
        if let Some(file) = &panels.viewing {
            self.key(format!("Close image · {}", file.name), Do::Hide);
        }
        self.label("Latest first");
        let messages = phone.messages.get(scope);
        let count = messages.map_or(0, |it| it.len());
        let offset = panels
            .offset
            .min(count.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE);
        if offset > 0 {
            self.key("Newer messages", Do::Offset(offset - PAGE_SIZE));
        }
        for entry in messages
            .into_iter()
            .flatten()
            .rev()
            .skip(offset)
            .take(PAGE_SIZE)
        {
            match entry {
                Entry::Notice(note) => self.label(note),
                Entry::Message {
                    name,
                    text,
                    files,
                    number,
                    user,
                    ..
                } => {
                    self.label(format!("{name}: {text}"));
                    if !text.is_empty() {
                        self.key("Copy message", Do::Copy(text.clone()));
                    }
                    for file in files {
                        if file.kind() == FileKind::Image {
                            self.key("View image", Do::View(Box::new(file.clone())));
                        }
                        self.key(
                            format!("Save {} · {}", file.name, file.describe()),
                            Do::Get(Box::new(file.clone()), false),
                        );
                        if matches!(file.kind(), FileKind::Sound | FileKind::Video) {
                            self.key(
                                if cfg!(target_arch = "wasm32") {
                                    "Play in browser"
                                } else {
                                    "Play in system player"
                                },
                                Do::Get(Box::new(file.clone()), true),
                            );
                        }
                    }
                    if state.may_erase(entry) {
                        self.confirm(
                            "Erase message for everyone",
                            Do::Erase(scope.clone(), *number),
                        );
                    }
                    if state.is_other(user) {
                        self.confirm(
                            format!("Block {name}"),
                            Do::Block(*user, name.clone(), true),
                        );
                        self.confirm(
                            format!(
                                "Report {name} · send only this message and its files to owners"
                            ),
                            Do::Report(scope.clone(), Box::new(entry.clone())),
                        );
                    }
                }
            }
        }
        if offset + PAGE_SIZE < count {
            self.key("Older messages", Do::Offset(offset + PAGE_SIZE));
        } else if state.earlier == Earlier::More {
            self.key("Load earlier messages", Do::Earlier(scope.clone()));
        }
        if let Some(keep) = state.keep {
            self.label(keep.limit.label());
            if keep.writable {
                for limit in Limit::CHOICES {
                    if limit != keep.limit {
                        self.confirm(
                            format!(
                                "Change retention: {} · older messages can be lost",
                                limit.label()
                            ),
                            Do::Keep(scope.clone(), limit),
                        );
                    }
                }
            }
        }
        self.participants(state);
    }

    fn participants(&mut self, state: &State) {
        for member in state.members.values().filter(|it| state.is_other(&it.user)) {
            let status = if member.muted && member.in_voice {
                "muted"
            } else if member.speaking {
                "speaking"
            } else if member.in_voice {
                "in voice"
            } else {
                "online"
            };
            self.label(format!("{} · {status}", member.name));
            let handle = &member.handle;
            if !handle.is_empty() && !member.blocked {
                use beamspeak_core::Relation;
                match state.contacts.relation(&member.user) {
                    Relation::Contact => {
                        self.key(format!("Write to @{handle}"), Do::Write(handle.clone()))
                    }
                    Relation::Asking => self.key(
                        format!("Accept @{handle}"),
                        Do::Contact(ContactAction::Ask(member.user)),
                    ),
                    Relation::Stranger => self.key(
                        format!("Ask @{handle} to be a contact"),
                        Do::Contact(ContactAction::Ask(member.user)),
                    ),
                    _ => {}
                }
            }
            let verb = if member.blocked { "Unblock" } else { "Block" };
            self.confirm(
                format!("{verb} {}", member.name),
                Do::Block(member.user, member.name.clone(), !member.blocked),
            );
        }
    }

    fn people(&mut self, state: &State, line: &str) {
        let contacts = &state.contacts;
        self.key("Search by name", Do::Search);
        self.key(
            "Write to @handles (comma separated)",
            Do::Write(line.into()),
        );
        self.key(
            "Look up contact link",
            Do::Contact(ContactAction::Look(line.into())),
        );
        if let Some((contact, _)) = &contacts.invited {
            self.key(
                format!("Ask @{}", contact.handle),
                Do::Contact(ContactAction::AskInvited),
            );
            self.key("Dismiss", Do::Contact(ContactAction::Dismiss));
        }
        if let Some(problem) = &contacts.problem {
            self.label(problem);
        }
        for contact in state.found.iter().flatten() {
            self.key(
                format!("Ask @{}", contact.handle),
                Do::Contact(ContactAction::Ask(contact.account)),
            );
        }
        for contact in &contacts.asking {
            self.key(
                format!("Accept @{}", contact.handle),
                Do::Contact(ContactAction::Ask(contact.account)),
            );
            self.key(
                format!("Decline @{}", contact.handle),
                Do::Contact(ContactAction::Decline(contact.account)),
            );
        }
        for (scope, direct) in state.listed_directs() {
            self.key(
                format!("Private · {}", direct.name()),
                Do::Page(Page::Chat(scope.clone())),
            );
        }
        for contact in &contacts.people {
            self.key(
                format!(
                    "Write to @{}{}",
                    contact.handle,
                    if contact.online { " · online" } else { "" }
                ),
                Do::Write(contact.handle.clone()),
            );
            self.confirm(
                format!("Remove @{}", contact.handle),
                Do::Contact(ContactAction::Remove(contact.account)),
            );
        }
        for contact in &contacts.asked {
            self.key(
                format!("Withdraw request to @{}", contact.handle),
                Do::Contact(ContactAction::Remove(contact.account)),
            );
        }
        for (user, name) in &state.blocked {
            self.key(
                format!("Unblock {name}"),
                Do::Block(*user, name.clone(), false),
            );
        }
        self.key(
            if state.discoverable {
                "Hide from search"
            } else {
                "Allow name search"
            },
            Do::Discover(!state.discoverable),
        );
        self.key(
            if contacts.shares_status {
                "Hide online status"
            } else {
                "Share online status"
            },
            Do::Contact(ContactAction::ShareStatus(!contacts.shares_status)),
        );
        if !contacts.link.is_empty() {
            self.label(&contacts.link);
            self.key("Copy contact link", Do::Copy(contacts.link.clone()));
        }
        self.key(
            if contacts.link.is_empty() {
                "Make contact link"
            } else {
                "End contact link"
            },
            Do::Contact(ContactAction::Link(contacts.link.is_empty())),
        );
        self.label("In the tower");
        self.participants(state);
    }

    fn media(&mut self, state: &State) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let on = crate::notices::enabled();
            self.key(
                if on {
                    "Disable system notifications"
                } else {
                    "Enable system notifications"
                },
                Do::Notify(!on),
            );
        }
        #[cfg(target_arch = "wasm32")]
        if beamspeak_browser::Notices::is_supported() {
            let on = beamspeak_browser::Notices::are_on();
            self.key(
                if on {
                    "Disable browser notifications"
                } else {
                    "Enable browser notifications"
                },
                Do::Notify(!on),
            );
        }
        self.label(state.voice_summary());
        self.label(&state.audio);
        self.key(
            if state.in_voice {
                "Leave voice"
            } else {
                "Join voice"
            },
            Do::Media(Action::Voice),
        );
        self.key(
            if state.muted { "Unmute" } else { "Mute" },
            Do::Media(Action::Mute),
        );
        #[cfg(not(target_arch = "wasm32"))]
        self.key(
            if state.captioning {
                "Stop captions"
            } else {
                "Start captions"
            },
            Do::Media(Action::Captions),
        );
        if let Some(why) = &state.caption_problem {
            self.label(why);
        }
        if state.can_share && state.in_voice {
            if crate::films::can_share_screens() {
                self.key("Share screen", Do::Media(Action::ShareScreen));
            }
            self.key("Share camera", Do::Media(Action::ShareCamera));
        }
        for it in state.sharing() {
            self.label(state.share_title(it));
            self.label(state.share_audience(it));
            self.key(
                "Stop sharing",
                Do::Media(Action::StopShare(it.place.unwrap())),
            );
        }
        for (it, _) in state.shown() {
            self.key(
                format!("Watch · {}", state.share_title(it)),
                Do::Media(Action::Look(it.number)),
            );
        }
    }

    fn policy(&mut self, state: &State, name: &str, policy: &Inviting, private: bool) {
        let change = |inviting, next_private| {
            Do::Policy(Box::new(Policy {
                name: name.into(),
                previous: policy.clone(),
                was_private: private,
                inviting,
                private: next_private,
            }))
        };
        if !name.is_empty() {
            self.confirm(
                if private {
                    "Open to all members including retained history"
                } else {
                    "Make private"
                },
                change(policy.clone(), !private),
            );
        }
        self.label(format!("Who can invite: {}", policy.label()));
        for choice in policy.choices() {
            if &choice != policy {
                self.confirm(choice.label(), change(choice, private));
            }
        }
        if let Inviting::Selected(selected) = policy
            && let Some(roster) = &state.roster
        {
            for person in roster.people.iter().filter(|it| !it.is_owner) {
                let mut new = policy.clone();
                new.toggle(person.user);
                let verb = if selected.contains(&person.user) {
                    "Disallow"
                } else {
                    "Allow"
                };
                self.key(
                    format!("{verb} invites by {}", person.name),
                    change(new, private),
                );
            }
        }
    }

    fn manage(&mut self, state: &State, name: &str) {
        let server = name.is_empty();
        let channel = state.channels.iter().find(|it| it.name == name);
        self.label(if server {
            state.server.clone()
        } else {
            format!("Access to #{name}")
        });
        if server {
            self.key("Servers in this tower", Do::Page(Page::Layout));
            self.confirm("Leave the tower and forget this return address", Do::Leave);
        }
        if (server && state.can_invite) || channel.is_some_and(|it| it.can_invite) {
            self.label("Type the number of people (default 1).");
            self.key(
                if server {
                    "Invite to server"
                } else {
                    "Invite without earlier messages"
                },
                Do::Invite(name.into(), false),
            );
            if !server && state.is_owner {
                self.confirm(
                    "Invite with all earlier messages",
                    Do::Invite(name.into(), true),
                );
            }
        }
        if let Some(invite) = state.invite.as_ref().filter(|it| it.channel == name) {
            self.label(&invite.link);
            self.key("Copy invite", Do::Copy(invite.link.clone()));
            self.key("Dismiss", Do::Dismiss);
        }
        for invite in state.open_invites(name) {
            self.label(&invite.link);
            self.key("Copy invite", Do::Copy(invite.link));
            self.confirm("Cancel invite", Do::CancelInvite(invite.code));
        }
        if channel.is_some_and(|it| it.granted) {
            self.confirm("Give up my access", Do::Revoke(name.into(), None));
        }
        if !(if server {
            state.can_manage
        } else {
            state.is_owner
        }) {
            return;
        }
        if !server {
            if channel.is_none_or(|it| it.remembered) {
                return;
            }
            let Some(access) = state.access.as_ref().filter(|it| it.name == name) else {
                return;
            };
            self.policy(state, name, &access.inviting, access.private);
            for person in &access.people {
                self.confirm(
                    format!("Revoke access for {}", person.name),
                    Do::Revoke(name.into(), Some(person.user)),
                );
            }
            self.confirm(
                format!("Delete #{name} and its history"),
                Do::Remove(name.into()),
            );
            return;
        }
        if let Some(rules) = state.rules {
            self.label(format!(
                "Sharing: {} · files: {} · {} bytes used",
                rules.sharing.label(),
                rules.files.label(),
                rules.file_space_used
            ));
            for allow in Allowed::CHOICES {
                if allow != rules.sharing {
                    self.confirm(
                        format!("Sharing: {}", allow.label()),
                        Do::Rules(Rules {
                            sharing: allow,
                            ..rules
                        }),
                    );
                }
                if allow != rules.files {
                    self.confirm(
                        format!("Files: {}", allow.label()),
                        Do::Rules(Rules {
                            files: allow,
                            ..rules
                        }),
                    );
                }
            }
            for (file_space, label) in rules.spaces() {
                self.confirm(
                    format!("Storage: {label}"),
                    Do::Rules(Rules {
                        file_space,
                        ..rules
                    }),
                );
            }
        }
        if let Some(roster) = &state.roster {
            self.policy(state, "", &roster.inviting, false);
            for person in &roster.people {
                if person.is_owner {
                    self.label(format!("Owner · {}", person.name));
                } else {
                    self.confirm(
                        format!("Remove {} from server", person.name),
                        Do::Kick(person.user),
                    );
                }
            }
        }
    }

    fn layout(&mut self, tower: &Tower, state: &State) {
        if tower.writable {
            self.label("These changes affect the shared tower. Enter a server address to add or a name to rename.");
            self.confirm("Add server", Do::AddServer);
        }
        for (index, site) in tower.layout.list(&state.server).into_iter().enumerate() {
            self.label(format!("{} · {}", site.name, site.url));
            if tower.writable && tower.layout.urls().contains(&site.url) {
                self.confirm(
                    format!("Rename {}", site.url),
                    Do::RenameServer(site.url.clone()),
                );
                if index > 0 {
                    if index > 1 {
                        self.key("Move earlier", Do::Shift(site.url.clone(), false));
                    }
                    self.key("Move later", Do::Shift(site.url.clone(), true));
                    self.confirm(
                        format!("Remove {} from tower", site.url),
                        Do::RemoveServer(site.url),
                    );
                }
            }
        }
    }
}

#[derive(Component)]
struct Body;
#[derive(Component)]
struct Line;
#[derive(Component)]
struct Header;

pub fn plugin(app: &mut App) {
    app.init_resource::<Panels>()
        .add_observer(press)
        .add_systems(Startup, build)
        .add_systems(Update, (drop_files, draw, scroll).chain());
}

fn build(mut commands: Commands, fonts: Res<Fonts>) {
    commands
        .spawn((
            Header,
            GlobalZIndex(100),
            Node {
                display: Display::None,
                position_type: PositionType::Absolute,
                top: px(12),
                right: px(12),
                width: percent(94),
                max_width: px(560),
                height: percent(84),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(14)),
                row_gap: px(8),
                ..default()
            },
            BackgroundColor(PANEL),
        ))
        .with_children(|parent| {
            parent
                .spawn(Node {
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(5),
                    row_gap: px(5),
                    flex_shrink: 0.,
                    ..default()
                })
                .with_children(|bar| {
                    for (label, page) in [
                        ("Channels", Page::Channels),
                        ("People", Page::People),
                        ("Media", Page::Media),
                        ("Server", Page::Server),
                    ] {
                        key(bar, label, Do::Page(page), &fonts);
                    }
                    key(bar, "Close (Esc)", Do::Close, &fonts);
                    #[cfg(not(target_arch = "wasm32"))]
                    key(bar, "Paste", Do::Paste, &fonts);
                });
            parent.spawn((
                Line,
                Text::default(),
                fonts.regular(16.),
                TextColor(YOU),
                Node {
                    max_height: px(108),
                    overflow: Overflow::clip(),
                    flex_shrink: 0.,
                    ..default()
                },
            ));
            parent.spawn((
                Body,
                ScrollPosition::default(),
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.,
                    min_height: px(0),
                    overflow: Overflow::scroll_y(),
                    row_gap: px(5),
                    ..default()
                },
            ));
        });
}

fn key(parent: &mut ChildSpawnerCommands, label: &str, action: Do, fonts: &Fonts) {
    let words = (Text::new(label), fonts.bold(14.), TextColor(TEXT));
    if let Do::Media(action) = action {
        parent.spawn(button(action)).with_child(words);
    } else {
        parent
            .spawn((
                action,
                Node {
                    padding: UiRect::axes(px(10), px(6)),
                    flex_shrink: 0.,
                    border_radius: BorderRadius::all(px(7)),
                    ..default()
                },
                BackgroundColor(RAISED),
            ))
            .with_child(words);
    }
}

#[allow(clippy::too_many_arguments)]
fn press(
    event: On<PointerClick>,
    buttons: Query<&Do>,
    mut panels: ResMut<Panels>,
    client: NonSend<Client>,
    mut typing: ResMut<Typing>,
    tower: Res<Tower>,
    #[cfg(not(target_arch = "wasm32"))] mut clipboard: ResMut<Clipboard>,
    #[cfg(not(target_arch = "wasm32"))] settings: Option<Res<crate::notices::Settings>>,
) {
    if panels.open()
        && event.button == PointerButton::Primary
        && let Ok(action) = buttons.get(event.entity)
    {
        match action {
            #[cfg(not(target_arch = "wasm32"))]
            Do::Notify(on) => {
                crate::notices::enable(*on);
                panels.note = settings
                    .and_then(|settings| settings.0.save_notifications(*on).err())
                    .map_or_else(String::new, |error| format!("Could not save: {error}"));
            }
            #[cfg(target_arch = "wasm32")]
            Do::Copy(text) => panels.browser.copy(text),
            #[cfg(not(target_arch = "wasm32"))]
            Do::Copy(text) => {
                panels.note = if clipboard.set_text(text.as_str()).is_ok() {
                    "Copied.".into()
                } else {
                    "Could not copy.".into()
                };
            }
            #[cfg(not(target_arch = "wasm32"))]
            Do::Paste => match clipboard.fetch_text().poll_result() {
                Some(Ok(text)) => panels.paste(&text),
                _ => panels.note = "No text available to paste.".into(),
            },
            _ => panels.click(action.clone(), &client, &mut typing, &tower),
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn drop_files(mut panels: ResMut<Panels>) {
    use tokio::sync::oneshot::error::TryRecvError;
    if let Some(message) = panels.browser.result() {
        panels.note = message;
    }
    if let Some(reading) = panels.reading.first_mut() {
        match reading.try_recv() {
            Ok(Ok(files)) => panels.files.extend(files),
            Ok(Err(problem)) => panels.note = problem,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => {}
        }
        panels.reading.clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn drop_files(
    mut events: MessageReader<FileDragAndDrop>,
    mut panels: ResMut<Panels>,
    client: NonSend<Client>,
) {
    if let Some(listing) = &mut panels.inputs.listing
        && let Some(result) = block_on(poll_once(listing))
    {
        panels.inputs.listing = None;
        match result {
            Ok(devices) => panels.inputs.devices = devices,
            Err(why) => panels.note = why,
        }
    }
    for event in events.read() {
        if let FileDragAndDrop::DroppedFile { path_buf, .. } = event
            && panels.open()
            && let Some(state) = client.0.phone.borrow().as_ref()
            && panels.page == Page::Chat(state.channel.clone())
            && state.is_online()
            && state.closed.is_none()
        {
            panels.attach(path_buf.clone(), state.clone());
        }
    }
    let mut i = 0;
    while i < panels.reading.len() {
        if let Some(result) = block_on(poll_once(&mut panels.reading[i])) {
            drop(panels.reading.remove(i));
            match result {
                Ok(file) => panels.files.push(file),
                Err(why) => panels.note = why,
            }
        } else {
            i += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    mut commands: Commands,
    client: NonSend<Client>,
    mut panels: ResMut<Panels>,
    phone: Res<Phone>,
    fonts: Res<Fonts>,
    tower: Res<Tower>,
    mut pictures: ResMut<Pictures>,
    mut header: Single<&mut Node, With<Header>>,
    mut line: Single<&mut Text, With<Line>>,
    body: Single<Entity, With<Body>>,
    mut previous: Local<Rows>,
    mut version: Local<u64>,
) {
    if !panels.shown {
        if header.display != Display::None {
            header.display = Display::None;
        }
        return;
    }
    if header.display != Display::Flex {
        header.display = Display::Flex;
    }
    let host = client.0.state.borrow();
    let shown = client.0.phone.borrow();
    if host.ringing.iter().any(|ring| {
        !previous
            .0
            .iter()
            .any(|(_, action)| matches!(action, Some(Do::Ring(old, true)) if **old == *ring))
    }) {
        panels.reset_scroll = true;
    }
    if let Some((_, Do::Policy(change))) = &panels.confirm
        && !change.current(&host)
    {
        panels.confirm = None;
        panels.note = "Access changed. Review the current settings.".into();
    }
    if panels.writing
        && panels.page == Page::People
        && let Some(state) = shown.as_ref()
        && is_direct(&state.channel)
    {
        panels.clear();
        panels.page = Page::Chat(state.channel.clone());
    }
    let hint = match panels.page {
        Page::Channels => "Channel name",
        Page::Invite => "Home channel invite link or code",
        Page::People => "Name, handles or contact link",
        Page::Server | Page::Access(_) => "Invite size",
        Page::Chat(_) => "Message",
        Page::Media => "Media",
        Page::Layout => "Server address or name",
    };
    let tail = panels
        .line
        .chars()
        .rev()
        .take(160)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<String>();
    line.set_if_neq(Text(format!("{hint}: {tail}_\n{}", panels.note)));
    let mut rows = Rows::default();
    rows.calls(&host);
    if let Some((label, command)) = &panels.confirm {
        rows.key(format!("Confirm: {label}"), command.clone());
        rows.key("Cancel", Do::Reset);
    } else {
        if let Some(tip) = &host.tip {
            rows.label(tip);
        }
        match &panels.page {
            Page::Channels => rows.channels(&host),
            Page::Invite => rows.key("Preview invite", Do::Preview),
            Page::Chat(scope) => {
                if let Some(state) = shown.as_ref().filter(|it| &it.channel == scope) {
                    rows.chat(state, &host, &phone, &panels);
                } else {
                    rows.label("Opening…");
                }
            }
            Page::People => rows.people(&host, &panels.line),
            Page::Media => {
                rows.media(&host);
                #[cfg(target_arch = "wasm32")]
                if beamspeak_browser::captions::available(&client.0) {
                    rows.key(
                        if host.captioning {
                            "Stop captions"
                        } else {
                            "Caption my default mic"
                        },
                        Do::Media(Action::Captions),
                    );
                }
                rows.key(
                    "Use default microphone",
                    Do::Microphone("default".into(), String::new()),
                );
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if panels.inputs.listing.is_none() {
                        rows.key("List microphones", Do::ListInputs);
                    } else {
                        rows.label("Looking for microphones…");
                    }
                    for (id, name) in &panels.inputs.devices {
                        rows.key(
                            format!("Use microphone · {name}"),
                            Do::Microphone(name.clone(), id.clone()),
                        );
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let devices = client.0.microphones.borrow();
                    if devices.is_empty() {
                        rows.label("Other microphones appear after you use voice.");
                    }
                    for (name, id) in devices.iter() {
                        rows.key(
                            format!("Use microphone · {name}"),
                            Do::Microphone(name.clone(), id.clone()),
                        );
                    }
                }
            }
            Page::Server => rows.manage(&host, ""),
            Page::Access(name) => rows.manage(&host, name),
            Page::Layout => rows.layout(&tower, &host),
        }
    }
    drop(shown);
    drop(host);
    if *previous == rows && *version == phone.version {
        return;
    }
    *version = phone.version;
    if let Page::Chat(scope) = &panels.page {
        pictures.turn_to(scope);
    }
    commands
        .entity(*body)
        .despawn_related::<Children>()
        .with_children(|parent| {
            let mut previews = 0;
            for (label, action) in &rows.0 {
                if matches!(action, Some(Do::Hide))
                    && let Some(file) = &panels.viewing
                {
                    if let Some(image) = pictures.full(file, &client) {
                        let (width, height) = file.fit(495., 640.);
                        parent.spawn((
                            ImageNode::new(image),
                            Node {
                                width: px(width),
                                max_width: percent(100),
                                aspect_ratio: Some(width / height),
                                flex_shrink: 0.,
                                ..default()
                            },
                        ));
                    } else {
                        parent.spawn((
                            Text::new("Loading image… If unavailable, try Save."),
                            fonts.regular(15.),
                            TextColor(TEXT),
                        ));
                    }
                }
                if let Some(Do::Get(file, false)) = action
                    && file.glimpse().is_some()
                    && previews < 24
                {
                    previews += 1;
                    if let Some(image) = pictures.of(file, &client) {
                        let (width, height) = file.fit(270., 200.);
                        parent.spawn((
                            ImageNode::new(image),
                            Node {
                                width: px(width),
                                height: px(height),
                                flex_shrink: 0.,
                                ..default()
                            },
                        ));
                    }
                }
                if let Some(action) = action {
                    key(parent, label, action.clone(), &fonts);
                } else if !label.is_empty() {
                    parent.spawn((
                        Text::new(label),
                        fonts.regular(15.),
                        TextColor(TEXT),
                        Node {
                            flex_shrink: 0.,
                            ..default()
                        },
                    ));
                }
            }
        });
    *previous = rows;
}

fn scroll(
    mut wheel: MessageReader<MouseWheel>,
    touches: Res<Touches>,
    mut panels: ResMut<Panels>,
    mut body: Single<(&ComputedNode, &mut ScrollPosition), With<Body>>,
) {
    let (node, position) = &mut *body;
    if panels.reset_scroll {
        panels.reset_scroll = false;
        position.0.y = 0.;
    }
    let max = ((node.content_size().y - node.size().y) * node.inverse_scale_factor()).max(0.);
    if panels.shown {
        for touch in touches.iter() {
            position.0.y = (position.0.y - touch.delta().y).clamp(0., max);
        }
    }
    for event in wheel.read() {
        if panels.shown {
            let unit = match event.unit {
                MouseScrollUnit::Line => 30.,
                MouseScrollUnit::Pixel => 1.,
            };
            position.0.y = (position.0.y - event.y * unit).clamp(0., max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamspeak_core::{Channel, ChannelAccess, Identity, Session, Status};

    fn state() -> State {
        Session::new(Identity::from_seed([7; 32]), None)
            .state()
            .clone()
    }

    #[test]
    fn return_only_reopens_ordinary_conversations() {
        for name in [
            "",
            "#music",
            "direct/bob",
            "inbox/me",
            "wss://example.org",
            beamspeak_tower::CHANNEL,
        ] {
            assert!(!ordinary(name));
        }
        assert!(ordinary("Music room"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn microphone_selection_is_local_to_this_session() {
        let panels = Panels::default();
        let selection = panels.input_selection();
        assert!(selection.borrow().is_none());
        panels.inputs.selected.send_replace(Some("device".into()));
        assert_eq!(selection.borrow().as_deref(), Some("device"));
        assert!(Panels::default().input_selection().borrow().is_none());
    }

    impl Rows {
        fn has(&self, action: &Do) -> bool {
            self.0.iter().any(|(_, item)| item.as_ref() == Some(action))
        }
    }

    #[test]
    fn quiet_open_and_explicit_creation_have_separate_controls() {
        let mut state = state();
        state.status = Status::Online;
        state.channels.push(Channel {
            name: "notes".into(),
            remembered: true,
            ..default()
        });
        for (owner, supported) in [(false, true), (true, false), (true, true)] {
            state.is_owner = owner;
            state.can_create_channel = supported;
            let mut rows = Rows::default();
            rows.channels(&state);
            assert!(rows.has(&Do::Open));
            assert!(rows.has(&Do::Page(Page::Chat("notes".into()))));
            assert!(!rows.has(&Do::Page(Page::Access("notes".into()))));
            for private in [true, false] {
                assert_eq!(rows.has(&Do::Create(private)), owner && supported);
            }
        }
        assert_eq!(channel(" ##notes "), Some("notes".into()));
        for invalid in [
            "",
            "tower",
            "direct/1",
            "inbox/2",
            "no\nway",
            &"x".repeat(129),
        ] {
            assert!(channel(invalid).is_none());
        }
    }

    #[test]
    fn management_requires_matching_access_and_confirmation() {
        let mut state = state();
        state.is_owner = true;
        state.channels.push(Channel {
            name: "work".into(),
            ..default()
        });
        state.access = Some(ChannelAccess {
            name: "work".into(),
            private: true,
            ..default()
        });
        let mut rows = Rows::default();
        rows.manage(&state, "other");
        assert!(rows.0.iter().all(|(_, action)| action.is_none()));
        rows.manage(&state, "work");
        assert!(!rows.has(&Do::Remove("work".into())));
        assert!(rows.0.iter().any(|(_, action)| matches!(action, Some(Do::Confirm(_, inner)) if **inner == Do::Remove("work".into()))));
    }

    #[test]
    fn changing_access_invalidates_an_old_policy_confirmation() {
        let mut state = state();
        state.is_owner = true;
        state.channels.push(Channel {
            name: "work".into(),
            ..default()
        });
        state.access = Some(ChannelAccess {
            name: "work".into(),
            ..default()
        });
        let mut rows = Rows::default();
        rows.manage(&state, "work");
        let change = rows
            .0
            .iter()
            .find_map(|(_, action)| {
                if let Some(Do::Confirm(_, inner)) = action
                    && let Do::Policy(change) = &**inner
                    && !change.private
                {
                    return Some(change);
                }
                None
            })
            .unwrap();
        assert!(change.current(&state));
        state.channels[0].private = true;
        assert!(!change.current(&state));
        state.channels[0].private = false;
        state.access.as_mut().unwrap().private = true;
        assert!(!change.current(&state));
        state.access.as_mut().unwrap().private = false;
        state.access.as_mut().unwrap().inviting = change.inviting.clone();
        assert!(!change.current(&state));
    }

    #[test]
    fn invites_are_scoped_and_previews_require_a_decision() {
        let mut state = state();
        state.status = Status::Online;
        state.invite = Some(beamspeak_core::OpenInvite {
            channel: "work".into(),
            link: "secret".into(),
            ..default()
        });
        let mut rows = Rows::default();
        rows.manage(&state, "");
        rows.manage(&state, "other");
        assert!(!rows.has(&Do::Dismiss));
        assert!(!rows.has(&Do::Copy("secret".into())));
        rows.manage(&state, "work");
        assert!(rows.has(&Do::Copy("secret".into())));
        let preview = Preview {
            channel: "work".into(),
            code: "ch-1".into(),
            ..default()
        };
        state.preview = Some(preview.clone());
        rows.channels(&state);
        assert!(rows.has(&Do::Respond(preview.clone(), true)));
        assert!(rows.has(&Do::Respond(preview, false)));
    }

    #[test]
    fn panels_offer_both_actions_for_an_incoming_call() {
        let mut state = state();
        let ring = Ring {
            from: "Bob".into(),
            scope: "direct/1".into(),
            ..default()
        };
        state.ringing.push(ring.clone());
        let mut rows = Rows::default();
        rows.calls(&state);
        for answer in [true, false] {
            assert!(rows.has(&Do::Ring(Box::new(ring.clone()), answer)));
        }
    }

    #[test]
    fn paging_and_reporting_use_the_selected_message_not_the_draft() {
        let mut state = state();
        state.channel = "work".into();
        state.earlier = Earlier::More;
        let mut phone = Phone::default();
        for i in 0..520 {
            phone.record("work".into(), Entry::Notice(i.to_string()), true);
        }
        let entry = Entry::Message {
            name: "Bob".into(),
            text: "selected".into(),
            timestamp_ms: 0,
            mentions: None,
            number: 1,
            user: [3; 32],
            missed_call: false,
            files: vec![],
        };
        phone.record("work".into(), entry.clone(), true);
        let mut panels = Panels {
            page: Page::Chat("work".into()),
            offset: 520,
            ..default()
        };
        panels.paste("private draft");
        let mut rows = Rows::default();
        rows.chat(&state, &state, &phone, &panels);
        assert!(rows.has(&Do::Earlier("work".into())));
        assert!(rows.has(&Do::Copy("selected".into())));
        let expected = Do::Report("work".into(), Box::new(entry));
        assert!(rows.0.iter().any(
            |(_, action)| matches!(action, Some(Do::Confirm(_, inner)) if **inner == expected)
        ));
        assert_eq!(panels.line, "private draft");
    }

    #[test]
    fn changing_the_audience_drops_pending_content() {
        let mut panels = Panels::default();
        panels.line.push_str("private");
        panels.files.push(NewFile::default());
        panels.confirm = Some(("Report".into(), Do::Reset));
        panels.clear();
        assert!(panels.line.is_empty() && panels.files.is_empty() && panels.confirm.is_none());
    }
}
