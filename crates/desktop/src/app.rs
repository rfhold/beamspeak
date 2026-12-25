use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use beamspeak_core::{LinkPhase, MAX_TEXT_BYTES, Member, State};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, KeyBinding, Subscription, Task, UniformListScrollHandle, Window, px,
};

use crate::log::Log;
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
    pub(crate) people: Rc<[Row]>,
    /// Whether the user wants to be connected.
    pub(crate) connected: bool,
    /// Why connecting did not work.
    pub(crate) problem: Option<String>,
    pub(crate) channels: Vec<String>,
    pub(crate) logs: HashMap<String, Log>,
    pub(crate) server: Entity<InputState>,
    pub(crate) through: Entity<InputState>,
    pub(crate) alias: Entity<InputState>,
    pub(crate) direct_voice: bool,
    /// Whether to show the options that few people need.
    pub(crate) options: bool,
    pub(crate) has_3d: bool,
    pub(crate) new_channel: Entity<InputState>,
    pub(crate) message: Entity<TextareaState>,
    /// Whom to remove if the user confirms it.
    pub(crate) removing: Option<[u8; 32]>,
    pub(crate) people_scroll: UniformListScrollHandle,
    /// Whether to show the members of the server instead of a channel.
    pub(crate) managing: bool,
    /// For what moves by itself.
    started: Instant,
    ticking: Option<Task<()>>,
    _subscriptions: [Subscription; 5],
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
        let options = start.through.is_some() || start.direct_voice;
        let through = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("wss://host")
                .default_value(start.through.unwrap_or_default())
        });
        let alias = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What others call you")
                .default_value(start.alias)
        });
        let new_channel = cx.new(|cx| InputState::new(window, cx).placeholder("Join a channel"));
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
        let (connect, also_connect, connect_as, enter, say) = (
            on_enter(Self::connect),
            on_enter(Self::connect),
            on_enter(Self::connect),
            on_enter(Self::enter_channel),
            on_enter(Self::say),
        );
        let subscriptions = [
            cx.subscribe_in(&server, window, move |this, _, event, window, cx| {
                connect(this, event, window, cx)
            }),
            cx.subscribe_in(&through, window, move |this, _, event, window, cx| {
                also_connect(this, event, window, cx)
            }),
            cx.subscribe_in(&alias, window, move |this, _, event, window, cx| {
                connect_as(this, event, window, cx)
            }),
            cx.subscribe_in(&new_channel, window, move |this, _, event, window, cx| {
                enter(this, event, window, cx)
            }),
            cx.subscribe_in(&message, window, move |this, _, event, window, cx| {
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
            people: Rc::default(),
            connected: false,
            problem: None,
            channels: start.channels,
            logs: HashMap::new(),
            server,
            through,
            alias,
            direct_voice: start.direct_voice,
            options,
            has_3d: start.has_3d,
            removing: None,
            new_channel,
            message,
            people_scroll: UniformListScrollHandle::new(),
            managing: false,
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
            Update::State(state) => {
                if self.state.is_none() {
                    self.message
                        .update(cx, |message, cx| message.focus(window, cx));
                }
                let channel = &state.channel;
                if self
                    .state
                    .as_ref()
                    .is_none_or(|old| old.channel != *channel)
                {
                    let placeholder = format!("Message #{channel}");
                    self.message.update(cx, |message, cx| {
                        message.set_placeholder(placeholder, window, cx);
                    });
                }
                self.log(&state.channel, cx);
                self.people = rows(&state).into();
                self.state = Some(*state);
            }
            Update::Chat(chat) => {
                self.log(&chat.channel, cx).add(chat.entry, cx);
            }
            Update::Problem(problem) => {
                self.disconnect(window, cx);
                self.problem = Some(problem);
            }
        }
        cx.notify();
    }

    /// The time that everything which moves goes by.
    pub(crate) fn seconds(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn is_moving(&self) -> bool {
        self.state.as_ref().is_some_and(|state| {
            let connects = |it: &Member| it.link_phase() == Some(LinkPhase::Connecting);
            let moves = |it: &Member| it.speaking || connects(it);
            state.is_waiting()
                || state.is_voice_waiting()
                || state.speaking
                || state.members.values().any(moves)
                || self.managing && state.is_online() && state.roster.is_none()
        })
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

    fn log(&mut self, channel: &str, cx: &mut App) -> &mut Log {
        let log = self.logs.entry(channel.into());
        log.or_insert_with(|| Log::new(cx))
    }

    fn send(&self, command: Command) {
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
        let through = self.through.read(cx).value().trim().to_string();
        self.connected = true;
        self.problem = None;
        self.logs.clear();
        self.send(Command::Connect {
            server,
            channel: self.channels[0].clone(),
            alias: self.alias.read(cx).value().trim().to_string(),
            through: Some(through).filter(|through| !through.is_empty()),
            direct_voice: self.direct_voice,
        });
        cx.notify();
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
        self.managing = false;
        self.send(command);
        self.server
            .update(cx, |server, cx| server.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn join(&mut self, channel: &str, cx: &mut Context<Self>) {
        self.manage(false, cx);
        self.send(Command::Join(channel.into()));
    }

    /// Joins the channel typed below the list, adding it to the list.
    fn enter_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_channel.read(cx).value();
        let name = name.trim().trim_start_matches('#').to_string();
        if name.is_empty() {
            return;
        }
        if !self.channels.contains(&name) {
            self.channels.push(name.clone());
        }
        self.join(&name, cx);
        self.new_channel
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    pub(crate) fn say(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message.read(cx).value().trim().to_string();
        let online = self.state.as_ref().is_some_and(State::is_online);
        // What cannot be sent stays, so that it can be sent later.
        if text.is_empty() || text.len() > MAX_TEXT_BYTES || !online {
            return;
        }
        self.send(Command::Say(text));
        self.message
            .update(cx, |message, cx| message.set_value("", window, cx));
        if let Some(log) = self.state.as_ref().and_then(|s| self.logs.get(&s.channel)) {
            log.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        }
        cx.notify();
    }

    pub(crate) fn toggle_voice(&mut self) {
        if let Some(state) = &self.state
            && (state.in_voice || state.is_online())
        {
            self.send(Command::SetVoice(!state.in_voice));
        }
    }

    pub(crate) fn toggle_mute(&mut self) {
        if let Some(state) = &self.state
            && state.in_voice
        {
            self.send(Command::SetMuted(!state.muted));
        }
    }

    pub(crate) fn sign_in(&mut self) {
        self.send(Command::SignIn);
    }

    /// Shows who may use the server, for owners.
    pub(crate) fn manage(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.managing != on {
            self.managing = on;
            self.removing = None;
            self.send(Command::WatchMembers(on));
            cx.notify();
        }
    }

    /// Asks once more before doing it.
    pub(crate) fn remove_member(&mut self, user: [u8; 32], cx: &mut Context<Self>) {
        if self.removing.take() == Some(user) {
            self.send(Command::RemoveMember(user));
        } else {
            self.removing = Some(user);
        }
        cx.notify();
    }

    pub(crate) fn invite(&mut self) {
        self.send(Command::Invite);
    }

    pub(crate) fn cancel_invite(&mut self, code: &str) {
        self.send(Command::CancelInvite(code.into()));
    }

    pub(crate) fn dismiss_invite(&mut self) {
        self.send(Command::DismissInvite);
    }

    pub(crate) fn toggle_captions(&mut self) {
        if let Some(state) = &self.state
            && state.in_voice
        {
            self.send(Command::SetCaptions(!state.captioning));
        }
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
        let Some(state) = &self.state else {
            return page.child(self.welcome(cx));
        };
        let wide = window.viewport_size().width >= px(ROOM_FOR_PEOPLE);
        page.child(
            h_flex()
                .size_full()
                .items_stretch()
                .child(self.sidebar(state, cx))
                .map(|row| match self.managing {
                    true => row.child(self.members(state, cx)),
                    false => row.child(self.chat(state, cx)),
                })
                .when(wide, |row| row.child(self.list_people(cx))),
        )
    }
}
