use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use beamspeak_core::{
    ContactAction, Earlier, Entry, Erase, Inviting, Limit, LinkPhase, MAX_INVITED, MAX_TEXT_BYTES,
    Member, State, Talk, is_direct, parse_server, put_first,
};
use beamspeak_tower::{Layout, Site};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, KeyBinding, Subscription, Task, UniformListScrollHandle, Window, px,
};

use crate::log::Log;
use crate::matter::{Act, Matter};
use crate::mention::Completion;
use crate::people::{Row, rows};
use crate::{Command, Start, Update};

gpui_kit::actions!(beamspeak, [ToggleVoice, ToggleMute, ToggleCaptions]);

/// Windows narrower than this do without the list of people.
const ROOM_FOR_PEOPLE: f32 = 840.;
/// Between pictures of what moves by itself. The whole window is drawn again.
const FRAME: Duration = Duration::from_millis(80);

pub fn bind_keys(cx: &mut App) {
    // The same keys as in the browser client.
    cx.bind_keys([
        KeyBinding::new("f2", ToggleVoice, None),
        KeyBinding::new("f3", ToggleMute, None),
        KeyBinding::new("f4", ToggleCaptions, None),
    ]);
}

/// Everything in the window.
pub struct BeamSpeak {
    commands: UnboundedSender<Command>,
    /// Absent until the user connects.
    pub(crate) state: Option<State>,
    /// The same for where the user is in voice.
    pub(crate) voice: Option<State>,
    /// The private conversation that takes the place of the channel, if any.
    pub(crate) phone: Option<State>,
    pub(crate) people: Rc<[Row]>,
    /// Whether the user wants to be connected.
    pub(crate) connected: bool,
    /// Why connecting did not work.
    pub(crate) problem: Option<String>,
    /// What else the user entered, by server.
    added: HashMap<String, Vec<String>>,
    /// The URL of the server that the user connected to.
    pub(crate) home: String,
    /// Where the user was before, the last one first.
    pub(crate) recent: Vec<String>,
    /// The server that the user may be about to make their home.
    pub(crate) moving: Option<String>,
    /// The servers to choose from, and whether the user may change them.
    pub(crate) layout: Layout,
    pub(crate) writable: bool,
    /// The same as a list, the one at home first.
    pub(crate) sites: Vec<Site>,
    /// By server and channel.
    pub(crate) logs: HashMap<(String, String), Log>,
    /// Servers with messages that the user has not seen.
    pub(crate) unread: HashSet<String>,
    pub(crate) server: Entity<InputState>,
    pub(crate) alias: Entity<InputState>,
    pub(crate) direct_voice: bool,
    /// Whether to show the options that few people need.
    pub(crate) options: bool,
    pub(crate) has_3d: bool,
    pub(crate) new_channel: Entity<InputState>,
    /// Whom to write to in private.
    pub(crate) new_person: Entity<InputState>,
    /// Lets the user into the server in view.
    pub(crate) invite_link: Entity<InputState>,
    /// For how many people the next invite is.
    pub(crate) invited: Entity<InputState>,
    /// Whether that shows what was said before.
    pub(crate) past: bool,
    /// Whose access the user looks at, in [`View::Channel`].
    pub(crate) managed: String,
    /// From someone who wants to be a contact.
    pub(crate) contact_link: Entity<InputState>,
    /// Whom to look for on the server in view.
    pub(crate) wanted: Entity<InputState>,
    pub(crate) new_name: Entity<InputState>,
    pub(crate) new_server: Entity<InputState>,
    /// The new name of the server that is being renamed.
    pub(crate) other_name: Entity<InputState>,
    pub(crate) renaming: Option<String>,
    /// Why the servers cannot be changed like that.
    pub(crate) servers_problem: Option<String>,
    pub(crate) message: Entity<TextareaState>,
    pub(crate) completion: Completion,
    /// Whom or what to remove if the user confirms it.
    pub(crate) removing: Option<Removal>,
    /// What to do about whom if the user confirms it.
    pub(crate) asking: Option<(Act, Matter)>,
    /// Why the user reports someone.
    pub(crate) reason: Entity<InputState>,
    pub(crate) people_scroll: UniformListScrollHandle,
    pub(crate) view: View,
    /// For what moves by itself.
    started: Instant,
    ticking: Option<Task<()>>,
    _subscriptions: [Subscription; 11],
}

/// What the user looks at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The contacts take its place where there is no channel.
    Chat,
    Contacts,
    /// What an invite leads to. Shown whenever there is one.
    Preview,
    /// Who has access to the channel in view.
    Channel,
    Members,
    Servers,
}

#[derive(Clone, PartialEq)]
pub enum Removal {
    Member([u8; 32]),
    /// From the channel whose access is in view.
    Guest([u8; 32]),
    /// The user's own access to that.
    Access,
    /// All of it.
    Channel,
    /// By its URL.
    Server(String),
    /// Those in the channel in view that this limit leaves no room for.
    Messages(Limit),
    /// Of the channel whose access is in view, and so of all that it kept.
    Privacy,
    /// The user's contact link, for a new one if this is set.
    Link(bool),
}

impl BeamSpeak {
    pub fn new(
        start: Start,
        commands: UnboundedSender<Command>,
        mut updates: UnboundedReceiver<Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("wss://host")
                .default_value(start.server)
        });
        let options = start.direct_voice;
        let alias = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What others call you")
                .default_value(start.alias)
        });
        let new_channel = cx.new(|cx| InputState::new(window, cx).placeholder("Join a channel"));
        let mut input = |hint| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let invite_link = input("Paste your invite link");
        let contact_link = input("Paste their contact link");
        let wanted = input("Find a member by name");
        let (new_name, new_server) = (input("Name"), input("wss://host"));
        let other_name = input("Name");
        let new_person = input("Write to @name");
        let reason = input("What is wrong? (optional)");
        let invited = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("1")
                .min(1.)
                .max(MAX_INVITED.into())
                .step(1.)
        });
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        let on_enter = |action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            move |this: &mut Self,
                  event: &InputEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    action(this, window, cx);
                }
                cx.notify();
            }
        };
        let (connect, connect_as, enter, write, say, redeem, add, rename, confirm) = (
            on_enter(Self::connect),
            on_enter(Self::connect),
            on_enter(Self::enter_channel),
            on_enter(Self::write_to_entered),
            on_enter(Self::say),
            on_enter(Self::use_invite),
            on_enter(Self::add_server),
            on_enter(Self::rename_server),
            on_enter(Self::confirm),
        );
        let subscriptions = [
            cx.subscribe_in(&server, window, move |this, _, event, window, cx| {
                connect(this, event, window, cx)
            }),
            cx.subscribe_in(&contact_link, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.look_up(window, cx);
                }
            }),
            cx.subscribe_in(&wanted, window, |this, _, event, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.search(cx);
                }
            }),
            cx.subscribe_in(&invite_link, window, move |this, _, event, window, cx| {
                redeem(this, event, window, cx)
            }),
            cx.subscribe_in(&new_server, window, move |this, _, event, window, cx| {
                add(this, event, window, cx)
            }),
            cx.subscribe_in(&other_name, window, move |this, _, event, window, cx| {
                rename(this, event, window, cx)
            }),
            cx.subscribe_in(&reason, window, move |this, _, event, window, cx| {
                confirm(this, event, window, cx)
            }),
            cx.subscribe_in(&alias, window, move |this, _, event, window, cx| {
                connect_as(this, event, window, cx)
            }),
            cx.subscribe_in(&new_channel, window, move |this, _, event, window, cx| {
                enter(this, event, window, cx)
            }),
            cx.subscribe_in(&new_person, window, move |this, _, event, window, cx| {
                write(this, event, window, cx)
            }),
            cx.subscribe_in(&message, window, move |this, _, event, window, cx| {
                if let InputEvent::Change = event {
                    this.completion = Completion::default();
                }
                say(this, event, window, cx)
            }),
        ];

        cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.next().await {
                let applied = this.update_in(cx, |this, window, cx| this.apply(update, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            commands,
            state: None,
            voice: None,
            phone: None,
            people: Rc::default(),
            connected: false,
            problem: None,
            added: HashMap::new(),
            home: String::new(),
            recent: start.recent,
            moving: None,
            layout: Layout::default(),
            writable: false,
            sites: Vec::new(),
            logs: HashMap::new(),
            unread: HashSet::new(),
            server,
            alias,
            direct_voice: start.direct_voice,
            options,
            has_3d: start.has_3d,
            removing: None,
            asking: None,
            reason,
            new_channel,
            new_person,
            invite_link,
            invited,
            past: false,
            managed: String::new(),
            contact_link,
            wanted,
            new_name,
            new_server,
            other_name,
            renaming: None,
            servers_problem: None,
            message,
            completion: Completion::default(),
            people_scroll: UniformListScrollHandle::new(),
            view: View::Chat,
            started: Instant::now(),
            ticking: None,
            _subscriptions: subscriptions,
        };
        if start.connect {
            this.connect(window, cx);
        } else {
            this.server
                .update(cx, |server, cx| server.focus(window, cx));
        }
        this
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            // Whatever was still on its way when the user left is ignored.
            _ if !self.connected => return,
            Update::State(state, voice) => {
                if self.state.is_none() {
                    self.message
                        .update(cx, |message, cx| message.focus(window, cx));
                }
                self.unread.remove(&state.server);
                if state.is_online() && state.server == self.home {
                    put_first(&mut self.recent, &self.home);
                }
                for channel in state.mentioned.iter().chain([&state.channel]) {
                    if !channel.is_empty() && !self.channels_of(&state).contains(channel) {
                        self.list_channel(&state.server, channel);
                    }
                }
                let before = self.place();
                self.state = Some(*state);
                self.voice = Some(*voice);
                self.arrive(before, window, cx);
            }
            Update::Phone(phone) => {
                let before = self.place();
                self.phone = phone.map(|phone| *phone);
                self.arrive(before, window, cx);
            }
            Update::Talk(Talk::Erase(erase)) => {
                if let Erase::Channel { server, channel } = &erase
                    && let Some(added) = self.added.get_mut(server)
                {
                    added.retain(|it| it != channel);
                }
                for ((server, channel), log) in &mut self.logs {
                    log.erase(|entry| erase.covers(server, channel, entry), cx);
                }
            }
            Update::Talk(Talk::Chat(chat)) => {
                let state = self.state.as_ref();
                if !chat.earlier
                    && matches!(chat.entry, Entry::Message { .. })
                    && state.is_some_and(|state| state.server != chat.server)
                {
                    self.unread.insert(chat.server.clone());
                }
                let log = self.log((chat.server, chat.channel), cx);
                if chat.earlier {
                    log.add_earlier(chat.entry, cx);
                } else {
                    log.add(chat.entry, cx);
                }
            }
            Update::Servers(layout, writable) => {
                self.sites = layout.list(&self.home);
                self.layout = layout;
                self.writable = writable;
            }
            Update::Problem(problem) => {
                self.disconnect(window, cx);
                self.problem = Some(problem);
            }
        }
        cx.notify();
    }

    /// Where the messages in view are: a channel or a private conversation.
    pub(crate) fn in_view(&self) -> Option<&State> {
        self.phone.as_ref().or(self.state.as_ref())
    }

    /// The server, the channel and what to call it.
    fn place(&self) -> Option<(String, String, String)> {
        let state = self.in_view()?;
        Some((state.server.clone(), state.channel.clone(), state.title()))
    }

    /// Shows what is in view now, given where the user was before.
    fn arrive(
        &mut self,
        before: Option<(String, String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.people = self.in_view().map(rows).unwrap_or_default().into();
        let is_there = |it: &State| it.channel == self.managed;
        if self.view == View::Channel && !self.state.as_ref().is_some_and(is_there) {
            self.turn_to(View::Chat, cx);
        }
        let now = self.place();
        if before == now {
            return;
        }
        if let Some(Removal::Messages(_)) = self.removing {
            self.removing = None;
        }
        self.asking = None;
        self.completion = Completion::default();
        if let Some((server, channel, title)) = now.filter(|it| !it.1.is_empty()) {
            self.log((server, channel), cx);
            let mark = if self.phone.is_some() { "" } else { "#" };
            self.message.update(cx, |message, cx| {
                message.set_placeholder(format!("Message {mark}{title}"), window, cx);
            });
        }
    }

    /// The time that everything which moves goes by.
    pub(crate) fn seconds(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn is_moving(&self) -> bool {
        let calls = |state: &State| state.directs.values().any(|it| !it.talking.is_empty());
        let states = [&self.state, &self.phone].into_iter().flatten();
        states.into_iter().any(|state| {
            let connects = |it: &Member| it.link_phase() == Some(LinkPhase::Connecting);
            let moves = |it: &Member| it.speaking || connects(it);
            state.is_waiting()
                || state.is_voice_waiting()
                || state.speaking
                || state.members.values().any(moves)
                || calls(state)
                || self.is_loading(state)
        }) || (self.voice.as_ref()).is_some_and(|it| it.speaking || it.is_voice_waiting())
    }

    /// Draws again and again for as long as something moves.
    fn keep_moving(&mut self, cx: &mut Context<Self>) {
        if !self.is_moving() {
            self.ticking = None;
        } else if self.ticking.is_none() {
            self.ticking = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(FRAME).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn log(&mut self, place: (String, String), cx: &mut App) -> &mut Log {
        self.logs.entry(place).or_insert_with(|| Log::new(cx))
    }

    pub(crate) fn site(&self, server: &str) -> Option<&Site> {
        self.sites.iter().find(|site| site.url == server)
    }

    /// What there is to look at.
    pub(crate) fn page(&self) -> View {
        if self.state.as_ref().is_some_and(|it| it.preview.is_some()) {
            return View::Preview;
        }
        let is_empty = self.in_view().is_none_or(|it| it.channel.is_empty());
        match self.view {
            View::Chat if is_empty => View::Contacts,
            view => view,
        }
    }

    /// What to list for this server.
    pub(crate) fn channels_of(&self, state: &State) -> Vec<String> {
        let mut channels: Vec<_> = state.channels.iter().map(|it| it.name.clone()).collect();
        for channel in self.added.get(&state.server).into_iter().flatten() {
            if !channels.contains(channel) {
                channels.push(channel.clone());
            }
        }
        channels
    }

    fn list_channel(&mut self, server: &str, name: &str) {
        let added = self.added.entry(server.into()).or_default();
        added.push(name.into());
    }

    pub(crate) fn send(&self, command: Command) {
        let _ = self.commands.unbounded_send(command);
    }
}

/// What the user does.
impl BeamSpeak {
    pub(crate) fn connect(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().trim().to_string();
        if server.is_empty() {
            return;
        }
        self.connected = true;
        self.problem = None;
        self.logs.clear();
        self.added.clear();
        self.unread.clear();
        self.home = parse_server(&server).0;
        self.layout = Layout::default();
        self.sites = self.layout.list(&self.home);
        self.writable = false;
        self.send(Command::Connect {
            server,
            alias: self.alias.read(cx).value().trim().to_string(),
            direct_voice: self.direct_voice,
        });
        cx.notify();
    }

    /// Connects to this server instead of any other.
    pub(crate) fn connect_to(&mut self, server: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state = None;
        self.voice = None;
        self.phone = None;
        self.moving = None;
        self.view = View::Chat;
        self.server
            .update(cx, |input, cx| input.set_value(server, window, cx));
        self.connect(window, cx);
    }

    pub(crate) fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_with(Command::Disconnect, window, cx);
    }

    pub(crate) fn visit_in_3d(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_with(Command::VisitIn3d, window, cx);
    }

    fn leave_with(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.connected = false;
        self.state = None;
        self.voice = None;
        self.phone = None;
        self.view = View::Chat;
        self.send(command);
        self.server
            .update(cx, |server, cx| server.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn join(&mut self, channel: &str, cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(Command::Join(channel.into()));
    }

    /// Closes what is in view, but stays on the server.
    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(match self.phone {
            Some(_) => Command::CloseDirect,
            None => Command::Join(String::new()),
        });
    }

    /// Goes to the private conversation with this scope.
    pub(crate) fn show_direct(&mut self, scope: &str, cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(Command::ShowDirect(scope.into()));
    }

    /// Goes to the private conversation with these people, once the server has
    /// found them.
    pub(crate) fn write_to(
        &mut self,
        people: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.turn_to(View::Chat, cx);
        self.send(Command::WriteTo(people));
        self.message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    fn write_to_entered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entered = self.new_person.read(cx).value();
        let names = entered.split([' ', ',']).filter(|name| !name.is_empty());
        let people: Vec<_> = names.map(String::from).collect();
        if !people.is_empty() {
            self.new_person
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.write_to(people, window, cx);
        }
    }

    /// Goes to where the user is in voice.
    pub(crate) fn go_to_voice(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(voice)) = (&self.state, &self.voice) else {
            return;
        };
        let (server, channel) = (voice.server.clone(), voice.channel.clone());
        if !is_direct(&channel) {
            self.turn_to(View::Chat, cx);
            return self.send(Command::Show { server, channel });
        }
        if server != state.server {
            self.show(&server, cx);
        }
        self.show_direct(&channel, cx);
    }

    /// Goes to the server at this URL, wherever the user was there.
    pub(crate) fn show(&mut self, server: &str, cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(Command::Show {
            server: server.into(),
            channel: String::new(),
        });
    }

    /// Joins the channel typed below the list, adding it to the list.
    fn enter_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_channel.read(cx).value();
        let name = name.trim().trim_start_matches('#').to_string();
        if name.is_empty() {
            return;
        }
        if let Some(state) = &self.state
            && !self.channels_of(state).contains(&name)
        {
            let server = state.server.clone();
            self.list_channel(&server, &name);
        }
        self.join(&name, cx);
        self.new_channel
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    pub(crate) fn say(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message.read(cx).value().trim().to_string();
        let is_open = |it: &State| it.is_online() && it.closed.is_none();
        let online = self.in_view().is_some_and(is_open);
        // What cannot be sent stays, so that it can be sent later.
        if text.is_empty() || text.len() > MAX_TEXT_BYTES || !online {
            return;
        }
        // Named here, so that private words never get into a channel.
        self.send(match self.phone {
            Some(_) => Command::SayDirect(text),
            None => Command::Say(text),
        });
        self.message
            .update(cx, |message, cx| message.set_value("", window, cx));
        let place = self
            .in_view()
            .map(|it| (it.server.clone(), it.channel.clone()));
        if let Some(log) = place.and_then(|place| self.logs.get(&place)) {
            log.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        }
        cx.notify();
    }

    pub(crate) fn toggle_voice(&mut self) {
        if let (Some(state), Some(voice)) = (&self.state, &self.voice)
            && (voice.in_voice || state.is_online())
        {
            self.send(match self.phone {
                Some(_) if !voice.in_voice => Command::SetCall(true),
                _ => Command::SetVoice(!voice.in_voice),
            });
        }
    }

    /// Joins voice in the private conversation in view, or leaves it.
    pub(crate) fn toggle_call(&mut self) {
        if let Some(phone) = &self.phone {
            self.send(Command::SetCall(!phone.in_voice));
        }
    }

    /// Moves the user's voice to the server in view.
    pub(crate) fn talk_here(&mut self) {
        self.send(Command::SetVoice(true));
    }

    pub(crate) fn toggle_mute(&mut self) {
        if let Some(voice) = self.voice.as_ref().filter(|voice| voice.in_voice) {
            self.send(Command::SetMuted(!voice.muted));
        }
    }

    pub(crate) fn sign_in(&mut self) {
        self.send(Command::SignIn);
    }

    pub(crate) fn turn_to(&mut self, view: View, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        for (other, on) in [(self.view, false), (view, true)] {
            if matches!(other, View::Members | View::Channel) {
                self.send(Command::WatchMembers(on));
            }
            if other == View::Channel {
                let channel = self.state.as_ref().map(|it| it.channel.clone());
                self.managed = channel.filter(|_| on).unwrap_or_default();
                let channel = on.then(|| self.managed.clone());
                self.send(Command::WatchChannel(channel));
            }
        }
        if let Some(state) = &self.state {
            if state.invite.is_some() {
                self.send(Command::DismissInvite);
            }
            if state.found.is_some() {
                self.send(Command::Search(String::new()));
            }
        }
        self.past = false;
        self.view = view;
        self.removing = None;
        self.asking = None;
        self.renaming = None;
        self.servers_problem = None;
        cx.notify();
    }

    /// Asks once more before doing it.
    pub(crate) fn remove(&mut self, what: Removal, cx: &mut Context<Self>) {
        if self.removing.take().as_ref() != Some(&what) {
            self.removing = Some(what);
        } else {
            match what {
                Removal::Member(user) => self.send(Command::RemoveMember(user)),
                Removal::Guest(user) => self.send(Command::Revoke {
                    channel: self.managed.clone(),
                    user: Some(user),
                }),
                Removal::Access => {
                    self.send(Command::Revoke {
                        channel: self.managed.clone(),
                        user: None,
                    });
                    self.turn_to(View::Chat, cx);
                }
                Removal::Channel => {
                    self.send(Command::RemoveChannel(self.managed.clone()));
                    self.turn_to(View::Chat, cx);
                }
                Removal::Server(url) => {
                    self.change_servers(|layout, _| layout.remove(&url));
                }
                Removal::Messages(limit) => self.send_keep(limit),
                Removal::Privacy => self.change_rules(|rules| rules.0 = false),
                Removal::Link(renew) => {
                    self.send(Command::Contact(ContactAction::Link(renew)));
                }
            }
        }
        cx.notify();
    }

    /// Has the channel keep messages for this long. Asks first if that deletes
    /// some.
    pub(crate) fn set_keep(&mut self, limit: Limit, cx: &mut Context<Self>) {
        let current = self
            .in_view()
            .and_then(|state| state.keep)
            .map(|keep| keep.limit);
        self.removing = None;
        if current.is_some_and(|current| limit < current) {
            self.remove(Removal::Messages(limit), cx);
        } else if current != Some(limit) {
            self.send_keep(limit);
        }
        cx.notify();
    }

    fn send_keep(&self, limit: Limit) {
        self.send(match self.phone {
            Some(_) => Command::SetDirectKeep(limit),
            None => Command::SetKeep(limit),
        });
    }

    /// Asks for older messages, if there are any.
    pub(crate) fn load_earlier(&mut self) {
        if let Some(state) = self.phone.as_mut().or(self.state.as_mut())
            && state.earlier == Earlier::More
        {
            // Not again before the answer.
            state.earlier = Earlier::Loading;
            self.send(Command::LoadEarlier);
        }
    }

    pub(crate) fn use_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.invite_link.read(cx).value().trim().to_string();
        if !link.is_empty() {
            self.send(Command::UseInvite(link));
            self.invite_link
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(crate) fn invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let people = self.invited.read(cx).value().trim().parse().unwrap_or(1);
        self.send(Command::Invite {
            people: people.clamp(1, MAX_INVITED),
            channel: self.managed.clone(),
            history: self.past,
        });
        self.invited
            .update(cx, |input, cx| input.set_value("1", window, cx));
    }

    /// Leaves the server if there is nothing else for the user.
    pub(crate) fn decline_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send(Command::DeclineInvite);
        let state = self.state.as_ref();
        if state.is_none_or(State::is_admitted) {
            return;
        }
        if state.is_some_and(|it| it.server == self.home) {
            self.disconnect(window, cx);
        } else {
            let home = self.home.clone();
            self.show(&home, cx);
        }
    }

    /// Finds out whose contact link that is.
    pub(crate) fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.contact_link.read(cx).value().trim().to_string();
        if !link.is_empty() {
            self.send(Command::Contact(ContactAction::Look(link)));
            self.contact_link
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(crate) fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.wanted.read(cx).value().trim().to_string();
        self.send(Command::Search(text));
    }

    /// Whether only those who were let in may enter the channel whose access is in
    /// view, and who can let others in there or into the server. For owners.
    pub(crate) fn rules(&self, state: &State) -> Option<(bool, Inviting)> {
        if self.managed.is_empty() {
            return Some((false, state.roster.as_ref()?.inviting.clone()));
        }
        let access = state.access.as_ref()?;
        Some((access.private, access.inviting.clone()))
    }

    pub(crate) fn change_rules(&self, change: impl FnOnce(&mut (bool, Inviting))) {
        let Some(mut rules) = self.state.as_ref().and_then(|it| self.rules(it)) else {
            return;
        };
        change(&mut rules);
        let (private, inviting) = rules;
        self.send(match self.managed.is_empty() {
            true => Command::SetInviting(inviting),
            false => Command::SetChannel {
                name: self.managed.clone(),
                private,
                inviting,
            },
        });
    }

    /// Whether the owner waits for who has access.
    pub(crate) fn is_loading(&self, state: &State) -> bool {
        let is_missing = match self.view {
            View::Members => state.can_manage && state.roster.is_none(),
            View::Channel => state.is_owner && state.access.is_none(),
            _ => false,
        };
        is_missing && state.is_online()
    }

    pub(crate) fn cancel_invite(&mut self, code: &str) {
        self.send(Command::CancelInvite(code.into()));
    }

    pub(crate) fn dismiss_invite(&mut self) {
        self.send(Command::DismissInvite);
    }

    pub(crate) fn toggle_captions(&mut self) {
        if let Some(voice) = self.voice.as_ref().filter(|voice| voice.in_voice) {
            self.send(Command::SetCaptions(!voice.captioning));
        }
    }

    /// Changes which servers there are to choose from, given also the URL of
    /// the home server. They appear once that one agrees. Returns whether this
    /// can work.
    pub(crate) fn change_servers(
        &mut self,
        change: impl FnOnce(&mut Layout, &str) -> beamspeak_tower::Result<()>,
    ) -> bool {
        let mut layout = self.layout.clone();
        let problem = change(&mut layout, &self.home).err();
        self.servers_problem = problem.map(|err| err.to_string());
        if self.servers_problem.is_none() {
            self.send(Command::SetServers(layout));
        }
        self.servers_problem.is_none()
    }

    pub(crate) fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, server) = (
            self.new_name.read(cx).value(),
            self.new_server.read(cx).value(),
        );
        if self.change_servers(|layout, _| layout.add(&name, &server)) {
            for input in [&self.new_name, &self.new_server] {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    /// Lets the user enter another name for this server.
    pub(crate) fn begin_renaming(
        &mut self,
        site: &Site,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = Some(site.url.clone());
        self.other_name.update(cx, |input, cx| {
            input.set_value(site.name.clone(), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn rename_server(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let name = self.other_name.read(cx).value();
        if let Some(url) = self.renaming.clone()
            && self.change_servers(|layout, _| layout.rename(&url, &name))
        {
            self.renaming = None;
        }
        cx.notify();
    }
}

impl Render for BeamSpeak {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_moving(cx);
        let page = v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &ToggleVoice, _, _| this.toggle_voice()))
            .on_action(cx.listener(|this, _: &ToggleMute, _, _| this.toggle_mute()))
            .on_action(cx.listener(|this, _: &ToggleCaptions, _, _| this.toggle_captions()));
        let (Some(state), Some(voice)) = (&self.state, &self.voice) else {
            return page.child(self.welcome(cx));
        };
        let view = self.page();
        let wide = window.viewport_size().width >= px(ROOM_FOR_PEOPLE);
        // Without the server, there is no conversation either.
        let troubled = match (state.status.trouble(), &self.phone) {
            (None, Some(phone)) if view == View::Chat => phone,
            _ => state,
        };
        let stage = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(self.tip(state, cx))
            .children(self.trouble(troubled, cx));
        page.child(
            h_flex()
                .size_full()
                .items_stretch()
                .children(self.strip(state, voice, cx))
                .child(self.sidebar(state, voice, cx))
                .child(match (view, &state.preview) {
                    (View::Preview, Some(preview)) => stage.child(self.preview(state, preview, cx)),
                    (View::Chat, _) => stage.child(self.chat(state, voice, cx)),
                    (View::Members | View::Channel, _) => stage.child(self.members(state, cx)),
                    (View::Servers, _) => stage.child(self.servers(cx)),
                    _ => stage.child(self.contacts(state, cx)),
                })
                .when(wide && view == View::Chat, |row| {
                    row.child(self.list_people(cx))
                }),
        )
    }
}
