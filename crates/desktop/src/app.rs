use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use beamspeak_core::{
    ContactAction, Earlier, Entry, Inviting, Limit, LinkPhase, MAX_INVITED, MAX_TEXT_BYTES, Member,
    State, Talk, parse_server, put_first,
};
use beamspeak_tower::{Layout, Site};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, KeyBinding, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, WindowId, px,
};

use crate::calls::RUNNING;
use crate::files::Files;
use crate::log::Log;
use crate::matter::{Act, Matter};
use crate::mention::Completion;
use crate::people::{Row, rows};
use crate::shares::Shares;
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
    /// What the system shows for this window, and where that leads: a server and
    /// a channel or conversation. By tag.
    pub(crate) notices: HashMap<String, (String, String)>,
    /// Whether the user looks at the window.
    pub(crate) attentive: bool,
    pub(crate) inputs: Inputs,
    pub(crate) files: Files,
    pub(crate) shares: Shares,
    pub(crate) direct_voice: bool,
    /// Whether to show the options that few people need.
    pub(crate) options: bool,
    pub(crate) has_3d: bool,
    /// Whether the next invite shows what was said before.
    pub(crate) past: bool,
    /// Whose access the user looks at, in [`View::Channel`].
    pub(crate) managed: String,
    pub(crate) renaming: Option<String>,
    /// Why the servers cannot be changed like that.
    pub(crate) servers_problem: Option<String>,
    pub(crate) completion: Completion,
    /// Whom or what to remove if the user confirms it.
    pub(crate) removing: Option<Removal>,
    /// What to do about whom if the user confirms it.
    pub(crate) asking: Option<(Act, Matter)>,
    pub(crate) people_scroll: UniformListScrollHandle,
    pub(crate) view: View,
    /// For what moves by itself.
    started: Instant,
    ticking: Option<Task<()>>,
    /// Absent while the client goes on without one.
    window: Option<AnyWindowHandle>,
    /// Whether to do that once the user closes the window.
    pub(crate) keeps_running: bool,
    pub(crate) notifications: bool,
    pub(crate) microphone: Option<(String, String)>,
    pub(crate) microphones: Option<Vec<(String, String)>>,
    pub(crate) finding_microphones: bool,
}

/// What the user types into. All of it belongs to one window.
pub(crate) struct Inputs {
    pub server: Entity<InputState>,
    pub alias: Entity<InputState>,
    pub new_channel: Entity<InputState>,
    /// Whom to write to in private.
    pub new_person: Entity<InputState>,
    /// Lets the user into the server in view.
    pub invite_link: Entity<InputState>,
    /// For how many people the next invite is.
    pub invited: Entity<InputState>,
    /// From someone who wants to be a contact.
    pub contact_link: Entity<InputState>,
    /// Whom to look for on the server in view.
    pub wanted: Entity<InputState>,
    pub new_name: Entity<InputState>,
    pub new_server: Entity<InputState>,
    /// The new name of the server that is being renamed.
    pub other_name: Entity<InputState>,
    pub message: Entity<TextareaState>,
    /// Why the user reports someone.
    pub reason: Entity<InputState>,
    _subscriptions: [Subscription; 12],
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

impl Inputs {
    fn new(
        server: SharedString,
        alias: SharedString,
        window: &mut Window,
        cx: &mut Context<BeamSpeak>,
    ) -> Self {
        let server = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("wss://host")
                .default_value(server)
        });
        let alias = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What others call you")
                .default_value(alias)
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
        let on_enter = |action: fn(&mut BeamSpeak, &mut Window, &mut Context<BeamSpeak>)| {
            move |this: &mut BeamSpeak,
                  event: &InputEvent,
                  window: &mut Window,
                  cx: &mut Context<BeamSpeak>| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    action(this, window, cx);
                }
                cx.notify();
            }
        };
        let (connect, connect_as, enter, write, say, redeem, add, rename, confirm) = (
            on_enter(BeamSpeak::connect),
            on_enter(BeamSpeak::connect),
            on_enter(BeamSpeak::enter_channel),
            on_enter(BeamSpeak::write_to_entered),
            on_enter(BeamSpeak::say),
            on_enter(BeamSpeak::use_invite),
            on_enter(BeamSpeak::add_server),
            on_enter(BeamSpeak::rename_server),
            on_enter(BeamSpeak::confirm),
        );
        let subscriptions = [
            cx.observe_window_activation(window, BeamSpeak::attend),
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
                if let InputEvent::Change = event {
                    cx.notify();
                }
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
        Self {
            server,
            alias,
            new_channel,
            new_person,
            invite_link,
            invited,
            contact_link,
            wanted,
            new_name,
            new_server,
            other_name,
            message,
            reason,
            _subscriptions: subscriptions,
        }
    }
}

impl BeamSpeak {
    pub fn new(
        start: Start,
        commands: UnboundedSender<Command>,
        mut updates: UnboundedReceiver<Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = Inputs::new(start.server.into(), start.alias.into(), window, cx);
        let this = cx.weak_entity();
        cx.on_system_notification_response(move |response, cx| {
            let shows = this.update(cx, |this, cx| this.respond(&response, cx));
            if shows.unwrap_or_default() {
                crate::show(cx);
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                let Ok(window) = this.read_with(cx, |this, _| this.window) else {
                    break;
                };
                let applied = match window {
                    Some(window) => window
                        .update(cx, |_, window, cx| {
                            this.update(cx, |this, cx| this.apply(update, Some(window), cx))
                        })
                        .flatten(),
                    None => this.update(cx, |this, cx| this.apply(update, None, cx)),
                };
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
            home: String::new(),
            recent: start.recent,
            moving: None,
            layout: Layout::default(),
            writable: false,
            sites: Vec::new(),
            logs: HashMap::new(),
            unread: HashSet::new(),
            inputs,
            files: Files::new(cx),
            shares: Shares::new(cx),
            direct_voice: start.direct_voice,
            options: start.direct_voice,
            has_3d: start.has_3d,
            removing: None,
            asking: None,
            past: false,
            managed: String::new(),
            renaming: None,
            servers_problem: None,
            completion: Completion::default(),
            people_scroll: UniformListScrollHandle::new(),
            view: View::Chat,
            notices: HashMap::new(),
            attentive: window.is_window_active(),
            started: Instant::now(),
            ticking: None,
            window: Some(window.window_handle()),
            keeps_running: start.keep_running,
            notifications: true,
            microphone: None,
            microphones: None,
            finding_microphones: false,
        };
        if start.connect {
            this.connect(window, cx);
        } else {
            this.inputs
                .server
                .update(cx, |server, cx| server.focus(window, cx));
        }
        this
    }

    /// Moves into another window, with what the user has typed.
    pub(crate) fn enter_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old = &self.inputs;
        let (server, alias) = (old.server.read(cx).value(), old.alias.read(cx).value());
        let draft = old.message.read(cx).value();
        self.inputs = Inputs::new(server, alias, window, cx);
        (self.renaming, self.removing, self.asking) = (None, None, None);
        self.completion = Completion::default();
        self.window = Some(window.window_handle());
        self.inputs
            .message
            .update(cx, |message, cx| message.insert(draft, window, cx));
        self.name_message(window, cx);
        self.show_pictures(cx);
        match self.connected {
            true => (self.inputs.message).update(cx, |message, cx| message.focus(window, cx)),
            false => (self.inputs.server).update(cx, |server, cx| server.focus(window, cx)),
        }
        self.send(Command::Hidden(false));
        self.attend(window, cx);
        self.calm(RUNNING, cx);
        cx.notify();
    }

    /// The user closed this window. Returns whether the client goes on.
    pub(crate) fn leave_window(&mut self, closed: WindowId, cx: &mut Context<Self>) -> bool {
        if self.window.is_some_and(|it| it.window_id() != closed) {
            return true;
        }
        self.window = None;
        self.show_pictures(cx);
        // Otherwise there is nothing to wait for.
        if !self.keeps_running || !self.connected {
            return false;
        }
        self.ticking = None;
        self.attentive = false;
        self.send(Command::Hidden(true));
        self.send(Command::Attend(false));
        self.follow_calls(cx);
        self.tell_of_running(cx);
        true
    }

    pub(crate) fn window(&self) -> Option<AnyWindowHandle> {
        self.window
    }

    pub(crate) fn keep_running(&mut self, on: bool, cx: &mut Context<Self>) {
        self.keeps_running = on;
        self.send(Command::KeepRunning(on));
        cx.notify();
    }

    fn apply(&mut self, update: Update, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let mut window = window;
        match update {
            Update::Microphones(devices) => {
                self.finding_microphones = false;
                self.microphones = Some(devices);
            }
            Update::Notifications(on) => {
                self.notifications = on;
                if !on {
                    self.calm_all(cx);
                }
            }
            // Whatever was still on its way when the user left is ignored.
            _ if !self.connected => return,
            Update::State(state, voice) => {
                if self.state.is_none()
                    && let Some(window) = window.as_deref_mut()
                {
                    self.inputs
                        .message
                        .update(cx, |message, cx| message.focus(window, cx));
                }
                self.unread.remove(&state.server);
                if state.is_online() && state.server == self.home {
                    put_first(&mut self.recent, &self.home);
                }
                let before = self.place();
                let was_online = self.state.as_ref().is_some_and(State::is_online);
                let is_back = state.is_online() && !was_online;
                self.state = Some(*state);
                if is_back {
                    self.load_again();
                }
                self.voice = Some(*voice);
                self.follow_calls(cx);
                self.arrive(before, window, cx);
            }
            Update::Phone(phone) => {
                let before = self.place();
                self.phone = phone.map(|phone| *phone);
                self.arrive(before, window, cx);
            }
            Update::Talk(Talk::Erase(erase)) => {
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
            Update::Talk(Talk::Alert(alert)) => self.alert(alert, cx),
            Update::Talk(Talk::Calm(tag)) => self.calm(&tag, cx),
            Update::Talk(Talk::File(loaded)) => self.file_loaded(loaded, cx),
            Update::Servers(layout, writable) => {
                self.sites = layout.list(&self.home);
                self.layout = layout;
                self.writable = writable;
            }
            Update::Pictures(pictures) => self.follow_pictures(pictures, cx),
            Update::ShareProblem(why) => self.share_failed(why),
            Update::Problem(problem) => {
                self.disconnect(window, cx);
                self.problem = Some(problem);
            }
            Update::IdentityProblem(problem) => {
                self.connected = false;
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
        window: Option<&mut Window>,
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
        self.load_again();
        self.completion = Completion::default();
        if let Some((server, channel, _)) = now.filter(|it| !it.1.is_empty()) {
            self.log((server, channel), cx);
            if let Some(window) = window {
                self.name_message(window, cx);
            }
        }
    }

    /// Says where the next message goes.
    fn name_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, title)) = self.place().filter(|it| !it.1.is_empty()) {
            let mark = if self.phone.is_some() { "" } else { "#" };
            self.inputs.message.update(cx, |message, cx| {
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
        for channel in state.mentioned.iter().chain([&state.channel]) {
            if !channel.is_empty() && !channels.contains(channel) {
                channels.push(channel.clone());
            }
        }
        channels
    }

    pub(crate) fn send(&self, command: Command) {
        let _ = self.commands.unbounded_send(command);
    }
}

/// What the user does.
impl BeamSpeak {
    pub(crate) fn connect(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let server = self.inputs.server.read(cx).value().trim().to_string();
        if server.is_empty() {
            return;
        }
        self.connected = true;
        self.problem = None;
        self.logs.clear();
        self.unread.clear();
        self.home = parse_server(&server).0;
        self.layout = Layout::default();
        self.sites = self.layout.list(&self.home);
        self.writable = false;
        self.send(Command::Connect {
            server,
            alias: self.inputs.alias.read(cx).value().trim().to_string(),
            direct_voice: self.direct_voice,
        });
        self.send(Command::Attend(self.attentive));
        cx.notify();
    }

    /// Connects to this server instead of any other.
    pub(crate) fn connect_to(&mut self, server: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state = None;
        self.voice = None;
        self.phone = None;
        self.moving = None;
        self.view = View::Chat;
        self.inputs
            .server
            .update(cx, |input, cx| input.set_value(server, window, cx));
        self.connect(window, cx);
    }

    pub(crate) fn disconnect(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.leave_with(Command::Disconnect, window, cx);
    }

    pub(crate) fn visit_in_3d(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_with(Command::VisitIn3d, Some(window), cx);
    }

    fn leave_with(
        &mut self,
        command: Command,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.connected = false;
        self.files.leave(window.as_deref_mut(), cx);
        self.leave_shares(cx);
        self.calm_all(cx);
        self.state = None;
        self.voice = None;
        self.phone = None;
        self.view = View::Chat;
        self.send(command);
        if let Some(window) = window {
            self.inputs
                .server
                .update(cx, |server, cx| server.focus(window, cx));
        }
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
        self.inputs
            .message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    fn write_to_entered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entered = self.inputs.new_person.read(cx).value();
        let names = entered.split([' ', ',']).filter(|name| !name.is_empty());
        let people: Vec<_> = names.map(String::from).collect();
        if !people.is_empty() {
            self.inputs
                .new_person
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.write_to(people, window, cx);
        }
    }

    /// Goes to where the user is in voice.
    pub(crate) fn go_to_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(voice) = &self.voice {
            let (server, channel) = (voice.server.clone(), voice.channel.clone());
            self.go_to(&server, &channel, cx);
        }
    }

    /// Goes to the server at this URL, wherever the user was there.
    pub(crate) fn show(&mut self, server: &str, cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(Command::Show {
            server: server.into(),
            channel: String::new(),
        });
    }

    pub(crate) fn typed_channel(&self, cx: &App) -> String {
        let name = self.inputs.new_channel.read(cx).value();
        name.trim().trim_start_matches('#').trim().to_string()
    }

    pub(crate) fn create_channel(
        &mut self,
        server: &str,
        name: &str,
        private: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &self.state else { return };
        if state.server != server
            || !state.is_online()
            || !state.is_owner
            || !state.can_create_channel
            || name != self.typed_channel(cx)
            || name.is_empty()
            || state
                .channels
                .iter()
                .any(|it| it.name == name && !it.remembered)
        {
            return;
        }
        self.send(Command::CreateChannel {
            server: server.into(),
            name: name.into(),
            private,
        });
        self.inputs
            .new_channel
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn enter_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.typed_channel(cx);
        if name.is_empty() {
            return;
        }
        self.join(&name, cx);
        self.inputs
            .new_channel
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.inputs
            .message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    pub(crate) fn say(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.inputs.message.read(cx).value().trim().to_string();
        let is_open = |it: &State| it.is_online() && it.closed.is_none();
        let online = self.in_view().is_some_and(is_open);
        // What cannot be sent stays, so that it can be sent later.
        let has_files = self.files.has_attached();
        if text.is_empty() && !has_files || text.len() > MAX_TEXT_BYTES || !online {
            return;
        }
        if has_files && !(self.files.is_ready() && self.may_send_files(cx)) {
            return;
        }
        let files = self.files.take_attached();
        let channel = self.in_view().map(|it| it.channel.clone());
        // Named here, so that private words never get into a channel.
        self.send(match self.phone {
            _ if has_files => Command::SendFiles {
                channel: channel.unwrap_or_default(),
                text,
                files,
            },
            Some(_) => Command::SayDirect(text),
            None => Command::Say(text),
        });
        self.inputs
            .message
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
        let link = self.inputs.invite_link.read(cx).value().trim().to_string();
        if !link.is_empty() {
            self.send(Command::UseInvite(link));
            self.inputs
                .invite_link
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(crate) fn invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let people = self
            .inputs
            .invited
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(1);
        self.send(Command::Invite {
            people: people.clamp(1, MAX_INVITED),
            channel: self.managed.clone(),
            history: self.past,
        });
        self.inputs
            .invited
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
            self.disconnect(Some(window), cx);
        } else {
            let home = self.home.clone();
            self.show(&home, cx);
        }
    }

    /// Finds out whose contact link that is.
    pub(crate) fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.inputs.contact_link.read(cx).value().trim().to_string();
        if !link.is_empty() {
            self.send(Command::Contact(ContactAction::Look(link)));
            self.inputs
                .contact_link
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(crate) fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.inputs.wanted.read(cx).value().trim().to_string();
        self.send(Command::Search(text));
    }

    /// Whether only those who were let in may enter the channel whose access is in
    /// view, and who can let others in there or into the server. For owners.
    pub(crate) fn rules(&self, state: &State) -> Option<(bool, Inviting)> {
        if self.managed.is_empty() {
            return Some((false, state.roster.as_ref()?.inviting.clone()));
        }
        let access = state.access.as_ref().filter(|it| it.name == self.managed)?;
        if !state
            .channels
            .iter()
            .any(|it| it.name == self.managed && !it.remembered)
        {
            return None;
        }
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
            self.inputs.new_name.read(cx).value(),
            self.inputs.new_server.read(cx).value(),
        );
        if self.change_servers(|layout, _| layout.add(&name, &server)) {
            for input in [&self.inputs.new_name, &self.inputs.new_server] {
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
        self.inputs.other_name.update(cx, |input, cx| {
            input.set_value(site.name.clone(), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn rename_server(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let name = self.inputs.other_name.read(cx).value();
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
        self.begin_messages();
        let page = v_flex()
            .relative()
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
            .children(self.calls(voice, cx))
            .children(self.shares(voice, window, cx))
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
        .children(self.viewer(cx))
        .children(self.filled(voice, cx))
    }
}
