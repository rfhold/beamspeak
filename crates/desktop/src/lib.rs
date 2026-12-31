//! The window of the desktop client.
//!
//! It knows nothing about networks or sound. What the user wants leaves as
//! [`Command`]s, and what happened arrives as [`Update`]s.

mod app;
mod assets;
mod calls;
mod chat;
mod contacts;
mod dots;
mod files;
mod log;
mod matter;
mod members;
mod mention;
mod people;
mod servers;
mod shares;
mod sidebar;
mod theme;
mod welcome;

use beamspeak_core::{
    Attachment, ContactAction, Inviting, Limit, NewFile, Rules, ShareSize, State, StoredFile, Talk,
};
use beamspeak_native::Pictures;
use beamspeak_tower::Layout;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, Global, QuitMode, WindowOptions};

pub use assets::Icons;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Leave any current server for this one.
    Connect {
        /// Or an invite link.
        server: String,
        /// What others should call the user.
        alias: String,
        /// Whether others in voice may see the user's IP address, on servers
        /// that do not relay voice.
        direct_voice: bool,
    },
    Disconnect,
    /// Look at another server, through the one connected to.
    Show {
        /// Its URL.
        server: String,
        /// Empty for wherever the user was there last.
        channel: String,
    },
    /// Get into the server in view with this link.
    UseInvite(String),
    /// Offer these servers to everyone.
    SetServers(Layout),
    /// Empty to leave the channel in view and stay on the server.
    Join(String),
    /// Accept what [`State::preview`] shows.
    AcceptInvite,
    DeclineInvite,
    Contact(ContactAction),
    /// Whether members of the server in view can find the user by name.
    SetDiscoverable(bool),
    /// Look for people who can be found. Empty to stop.
    Search(String),
    CloseDirect,
    /// Look at the private conversation with this scope.
    ShowDirect(String),
    /// Look at the one with these people, by handle.
    WriteTo(Vec<String>),
    Say(String),
    /// In the private conversation in view.
    SayDirect(String),
    /// To the channel or private conversation in view, along with files.
    SendFiles {
        channel: String,
        text: String,
        files: Vec<NewFile>,
    },
    /// Do not send that message, of the channel or conversation in view.
    CancelSending(String, u64),
    /// Get what a file of a message consists of, or its preview.
    LoadFile(Attachment, StoredFile),
    /// Decide what people may do on the server in view, for owners.
    SetRules(Rules),
    /// Have the channel in view keep messages for this long, for owners.
    SetKeep(Limit),
    SetDirectKeep(Limit),
    /// Get messages from before those that arrived.
    LoadEarlier,
    SetVoice(bool),
    /// Join voice in the private conversation in view, or hang up.
    SetCall(bool),
    /// Join a call that rings, on the server with this URL.
    Answer {
        server: String,
        scope: String,
    },
    Decline {
        server: String,
        scope: String,
    },
    /// Whether to do without notifications of this channel or conversation, on
    /// the server in view.
    Silence(String, bool),
    /// Whether the user looks at the window.
    Attend(bool),
    /// Whether the client goes on without a window now.
    Hidden(bool),
    /// Whether to do that once the user closes the window. Also the next time.
    KeepRunning(bool),
    Notifications(bool),
    ListMicrophones,
    Microphone(Option<String>),
    SetMuted(bool),
    /// Whether to show people what the user says as text.
    SetCaptions(bool),
    /// Leave for the 3D client, on the current server.
    VisitIn3d,
    /// Sign in with the browser, on a server that wants that.
    SignIn,
    /// Whether to keep [`State::roster`], for owners.
    WatchMembers(bool),
    /// Take back someone's membership.
    RemoveMember([u8; 32]),
    /// Whether to keep [`State::access`] of a channel, for owners.
    WatchChannel(Option<String>),
    /// Ask for a link that lets people in.
    Invite {
        people: u32,
        /// Empty for the whole server.
        channel: String,
        /// Whether to show what was said there before.
        history: bool,
    },
    /// Decide who can let others into the server.
    SetInviting(Inviting),
    CreateChannel {
        server: String,
        name: String,
        private: bool,
    },
    SetChannel {
        name: String,
        private: bool,
        inviting: Inviting,
    },
    /// Delete a channel with all that it kept.
    RemoveChannel(String),
    /// Take back someone's access to a channel, or give up one's own.
    Revoke {
        channel: String,
        user: Option<[u8; 32]>,
    },
    /// Stop showing that link.
    DismissInvite,
    /// Have nothing to do with someone and their agents any more, or again.
    Block {
        user: [u8; 32],
        name: String,
        blocked: bool,
    },
    /// Tell the server's owners about someone in the channel in view, or about
    /// a message there.
    Report {
        channel: String,
        user: [u8; 32],
        number: u64,
        text: String,
        files: Vec<Attachment>,
        reason: String,
    },
    /// Delete a message in the channel in view for everyone.
    Erase {
        channel: String,
        number: u64,
    },
    /// Make the invite with this code worthless.
    CancelInvite(String),
    /// Let the user choose a screen or window, and show it to people in voice.
    ShareScreen,
    ShareCamera,
    /// In this place. See [`beamspeak_core::Share::place`].
    StopShare(usize),
    /// Watch what someone shares, by [`beamspeak_core::Share::number`], or no
    /// longer do. Only one is in full size.
    Watch(u32, Option<ShareSize>),
}

#[derive(Debug, Clone)]
pub enum Update {
    /// The server in view, and the one where the user is in voice. While they
    /// are not, these are the same.
    State(Box<State>, Box<State>),
    /// The private conversation in view, if any. Its channel is the scope.
    Phone(Option<Box<State>>),
    /// The servers to choose from, and whether the user may change them.
    Servers(Layout, bool),
    Talk(Talk),
    /// Where the pictures of what people share appear.
    Pictures(watch::Receiver<Pictures>),
    /// Nothing is shared, for this reason.
    ShareProblem(String),
    /// The last [`Command::Connect`] cannot work, for this reason.
    Problem(String),
    IdentityProblem(String),
    Notifications(bool),
    Microphones(Vec<(String, String)>),
}

/// What to show first.
pub struct Start {
    /// Suggested to the user.
    pub server: String,
    /// Where the user was before, the last one first.
    pub recent: Vec<String>,
    /// Suggested to the user.
    pub alias: String,
    /// Connect to the server without asking.
    pub connect: bool,
    /// Suggested to the user, as in [`Command::Connect`].
    pub direct_voice: bool,
    /// Whether the 3D client is installed.
    pub has_3d: bool,
    /// Whether to go on when the user closes the window.
    pub keep_running: bool,
}

/// Outlives its window if the user wants that.
struct Running(Entity<app::BeamSpeak>);

impl Global for Running {}

pub fn open(
    cx: &mut App,
    start: Start,
    commands: UnboundedSender<Command>,
    updates: UnboundedReceiver<Update>,
) {
    gpui_kit::init(cx);
    assets::load_fonts(cx);
    theme::apply(cx);
    app::bind_keys(cx);
    gpui_kit::open_window(window_options(cx), cx, |window, cx| {
        let view = cx.new(|cx| app::BeamSpeak::new(start, commands, updates, window, cx));
        cx.set_global(Running(view.clone()));
        view
    })
    .detach_and_log_err(cx);
    cx.set_quit_mode(QuitMode::Explicit);
    cx.on_window_closed(|cx, window| {
        let view = running(cx);
        let goes_on = view.is_some_and(|it| it.update(cx, |it, cx| it.leave_window(window, cx)));
        if !goes_on {
            cx.quit();
        }
    })
    .detach();
}

/// Brings the window to the front, or opens another one if the user closed it.
pub fn show(cx: &mut App) {
    let Some(view) = running(cx) else {
        return;
    };
    cx.activate(true);
    if let Some(window) = view.read(cx).window() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return;
    }
    gpui_kit::open_window(window_options(cx), cx, |window, cx| {
        view.update(cx, |it, cx| it.enter_window(window, cx));
        view
    })
    .detach_and_log_err(cx);
}

fn running(cx: &App) -> Option<Entity<app::BeamSpeak>> {
    cx.try_global::<Running>().map(|it| it.0.clone())
}

fn window_options(cx: &App) -> WindowOptions {
    use gpui_kit::{Bounds, TitlebarOptions, WindowBounds, px, size};
    let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(480.), px(400.))),
        app_id: Some("beamspeak".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("BeamSpeak".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}
