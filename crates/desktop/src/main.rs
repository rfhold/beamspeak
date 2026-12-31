//! Text and voice channels in a window.
// Without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod door;
mod mic_check;

use std::path::PathBuf;
use std::process;

use anyhow::{Context, Result};
use beamspeak_core::{Identity, ShareSize, State, Status, hex, is_direct, parse_server};
use beamspeak_desktop::{Command, Icons, Start, Update};
use beamspeak_native::cli::{ClientArgs, DEFAULT_SERVER};
use beamspeak_native::{Capture, Engine, SystemAudio};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use clap::Parser;
use door::Door;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use futures_util::future::LocalBoxFuture;

/// BeamSpeak desktop client
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(flatten)]
    client: ClientArgs,

    /// Show the connection screen instead of returning to a saved server.
    #[arg(long, conflicts_with = "url")]
    no_resume: bool,

    /// Print your public key, for a server's allowlist, and exit.
    #[arg(long)]
    show_key: bool,

    /// Show how loud the microphone is for five seconds and exit. Nothing is
    /// played, stored or sent.
    #[arg(long, conflicts_with = "show_key")]
    check_mic: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.check_mic {
        return mic_check::run(args.client.gate);
    }
    // An address asks for a window of its own.
    if !args.show_key
        && !args.no_resume
        && args.client.url.is_none()
        && args.client.door().is_ok_and(|it| door::knock(&it))
    {
        return Ok(());
    }
    if args.show_key {
        let identity = args.client.load_identity()?;
        println!("{}", hex(&identity.public_key()));
        return Ok(());
    }
    let room = args.resume();
    let recent = args.client.load_servers();
    let start = Start {
        connect: args.client.url.is_some() || room.is_some(),
        direct_voice: args.client.direct_voice,
        alias: args.client.load_alias(),
        server: args
            .client
            .url
            .clone()
            .or_else(|| room.as_ref().map(|it| it.0.clone()))
            .unwrap_or_else(|| {
                let last = recent.first().cloned();
                last.unwrap_or_else(|| DEFAULT_SERVER.into())
            }),
        recent,
        has_3d: client_in_3d().is_some(),
        keep_running: args.client.load_keep_running(),
    };
    let app = gpui_kit::application().with_assets(Icons);
    // From the dock.
    app.on_reopen(beamspeak_desktop::show);
    app.run(move |cx| {
        // Windows shows no notifications without this.
        #[cfg(target_os = "windows")]
        cx.set_app_identity("io.beamspeak", "BeamSpeak");
        let (command_sender, commands) = unbounded();
        let (updates, update_receiver) = unbounded();
        let _ = updates.unbounded_send(Update::Notifications(args.client.notifications()));
        let (knocks, mut knocked) = unbounded();
        let client = Client {
            args: args.client,
            identity: None,
            microphone: tokio::sync::watch::Sender::new(None),
            resume: room,
            last: None,
            engine: None,
            choosing: None,
            sign_in: false,
            arriving: None,
            updates,
            knocks,
            door: None,
        };
        cx.spawn(async |_| client.run(commands).await).detach();
        beamspeak_desktop::open(cx, start, command_sender, update_receiver);
        cx.spawn(async move |cx| {
            while knocked.next().await.is_some() {
                cx.update(beamspeak_desktop::show);
            }
        })
        .detach();
    });
    Ok(())
}

impl Args {
    fn resume(&self) -> Option<(String, String)> {
        if self.no_resume || self.client.url.is_some() {
            return None;
        }
        self.client.profile().ok()?.last_room()
    }
}

#[test]
fn automatic_return_is_separate_from_recents_and_never_replaces_a_missing_key() {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).unwrap();
    let dir = std::env::temp_dir().join(format!("bs-desktop-{}", hex(&nonce)));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("test.key");
    let load = |options: &[&str]| {
        let mut args = Args::parse_from(std::iter::once("desktop").chain(options.iter().copied()));
        args.client.identity = Some(path.clone());
        args
    };
    let args = load(&[]);
    let profile = args.client.profile().unwrap();
    profile.save_server("wss://old.test").unwrap();
    assert_eq!(args.resume(), None);
    profile
        .save_last_room(Some(("wss://new.test", "music")))
        .unwrap();
    assert_eq!(
        args.resume(),
        Some(("wss://new.test".into(), "music".into()))
    );
    assert_eq!(load(&["--no-resume"]).resume(), None);
    assert_eq!(load(&["wss://other.test"]).resume(), None);
    assert!(args.client.load_identity().is_err());
    assert!(!path.exists());
    std::fs::write(&path, [3; 32]).unwrap();
    assert!(args.client.load_identity().is_ok());
    assert!(args.client.notifications());
    args.client.save_notifications(false).unwrap();
    assert!(!load(&[]).client.notifications());
    profile.save_last_room(None).unwrap();
    assert_eq!(args.resume(), None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The program next to this one, as named by the packages or by Cargo.
fn client_in_3d() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let candidates = ["beamspeak-tower", "beamspeak-spatial"]
        .map(|it| program.with_file_name(format!("{it}{}", std::env::consts::EXE_SUFFIX)));
    candidates.into_iter().find(|path| path.is_file())
}

/// Connects the window to an engine, one per server visited.
struct Client {
    args: ClientArgs,
    identity: Option<Identity>,
    microphone: tokio::sync::watch::Sender<Option<String>>,
    resume: Option<(String, String)>,
    last: Option<(String, String)>,
    engine: Option<Engine>,
    /// While the user chooses what to share, and where they were in voice then.
    choosing: Option<(Choosing, Option<(String, String)>)>,
    /// Whether connecting includes signing in, because the user just asked for it.
    sign_in: bool,
    /// The server to remember once the user gets in.
    arriving: Option<String>,
    updates: UnboundedSender<Update>,
    /// Where to say that someone started the program again.
    knocks: UnboundedSender<()>,
    /// While there is no window.
    door: Option<Door>,
}

/// Nothing if the user changes their mind.
type Choosing = LocalBoxFuture<'static, Result<Option<Capture>, String>>;

impl Client {
    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        loop {
            tokio::select! {
                command = commands.next() => match command {
                    Some(command) => self.obey(command),
                    None => return,
                },
                (chosen, place) = chosen(&mut self.choosing) => self.share(chosen, place),
                update = news(&mut self.engine) => {
                    self.sign_in(&update);
                    self.remember(&update);
                    if let Update::Servers(layout, _) = &update {
                        let urls = layout.urls();
                        self.update(move |client| client.keep_open(&urls));
                    }
                    self.report(update);
                }
            }
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Connect {
                server,
                alias,
                direct_voice,
            } => {
                if self.identity.is_none() {
                    match self.args.load_identity() {
                        Ok(identity) => self.identity = Some(identity),
                        Err(err) => {
                            eprintln!("cannot load identity: {err:#}");
                            let why = if self.args.identity.is_some() {
                                "Check access to your original identity file or restore it from backup, then retry."
                            } else {
                                "Unlock your system keyring or restore the original BeamSpeak credential, then retry."
                            };
                            return self.report(Update::IdentityProblem(why.into()));
                        }
                    }
                }
                if let Err(err) = self.args.save_alias(&alias) {
                    eprintln!("cannot remember the alias: {err:#}");
                }
                self.arriving = Some(parse_server(&server).0);
                self.args.url = Some(server.clone());
                let args = ClientArgs {
                    url: Some(server),
                    alias: Some(alias),
                    direct_voice,
                    ..self.args.clone()
                };
                self.connect(args);
            }
            Command::Disconnect => {
                if self.engine.take().is_some() {
                    self.save_room(None);
                }
                self.resume = None;
                self.arriving = None;
                self.sign_in = false;
            }
            Command::Show { server, channel } => {
                self.update(move |client| client.show(&server, &channel));
            }
            Command::UseInvite(link) => self.update(move |client| client.use_invite(&link)),
            Command::SetServers(layout) => {
                let value = layout.to_json();
                self.update(move |client| client.set_object(CHANNEL, LAYOUT, value));
            }
            Command::VisitIn3d => {
                self.engine = None;
                if let Err(err) = self.visit_in_3d() {
                    eprintln!("cannot start the 3D client: {err:#}");
                }
            }
            Command::Join(channel) => self.update(move |client| {
                client.close_direct();
                client.join(&channel);
            }),
            Command::AcceptInvite => self.update(|client| client.accept_invite()),
            Command::DeclineInvite => self.update(|client| client.decline_invite()),
            Command::Contact(action) => self.update(move |client| client.contact(action)),
            Command::SetDiscoverable(on) => {
                self.update(move |client| client.set_discoverable(on));
            }
            Command::Search(text) => self.update(move |client| client.search_people(&text)),
            Command::CloseDirect => self.update(|client| client.close_direct()),
            Command::ShowDirect(scope) => self.update(move |client| client.show_direct(&scope)),
            Command::WriteTo(people) => self.update(move |client| {
                // Otherwise the last one would say why this is not possible.
                client.close_direct();
                client.open_direct(&people);
            }),
            Command::SayDirect(text) => self.update(move |client| client.say_direct(&text)),
            Command::SetDirectKeep(limit) => {
                self.update(move |client| client.set_direct_keep(limit));
            }
            Command::SetCall(on) => self.update(move |client| client.set_call(on)),
            Command::Answer { server, scope } => {
                self.update(move |client| client.answer(&server, &scope));
            }
            Command::Decline { server, scope } => {
                self.update(move |client| client.decline(&server, &scope));
            }
            Command::Silence(scope, on) => {
                self.update(move |client| client.silence(&scope, on));
            }
            Command::Attend(on) => self.update(move |client| client.set_attentive(on)),
            Command::Hidden(on) => self.door = if on { self.open_door() } else { None },
            Command::ListMicrophones => {
                let updates = self.updates.clone();
                std::thread::spawn(move || {
                    let devices = SystemAudio::microphones().unwrap_or_default();
                    let _ = updates.unbounded_send(Update::Microphones(devices));
                });
            }
            Command::Microphone(id) => {
                self.microphone.send_replace(id);
            }
            Command::Notifications(on) => {
                if let Err(err) = self.args.save_notifications(on) {
                    eprintln!("cannot remember notification setting: {err:#}");
                }
            }
            Command::KeepRunning(on) => {
                if let Err(err) = self.args.save_keep_running(on) {
                    eprintln!("cannot remember that: {err:#}");
                }
            }
            Command::Say(text) => self.update(move |session| session.say(&text)),
            Command::SendFiles {
                channel,
                text,
                files,
            } => self.update(move |client| client.send_files(&channel, &text, files)),
            Command::CancelSending(channel, id) => {
                self.update(move |client| client.cancel_sending(&channel, id));
            }
            Command::LoadFile(file, part) => {
                self.update(move |client| client.load_file(&file, &part));
            }
            Command::SetRules(rules) => self.update(move |client| client.set_rules(rules)),
            Command::SetKeep(limit) => self.update(move |client| client.set_keep(limit)),
            Command::LoadEarlier => self.update(|client| match client.phone() {
                Some(_) => client.load_earlier_direct(),
                None => client.load_earlier(),
            }),
            Command::SetVoice(on) => self.update(move |session| session.set_voice(on)),
            // The system asks only once at a time.
            Command::ShareScreen | Command::ShareCamera if self.choosing.is_some() => {}
            Command::ShareScreen => self.choose(Box::pin(beamspeak_capture::screen())),
            Command::ShareCamera => {
                let camera = async { beamspeak_capture::camera().await.map(Some) };
                self.choose(Box::pin(camera));
            }
            Command::StopShare(place) => self.update(move |client| client.stop_share(place)),
            Command::Watch(number, Some(ShareSize::Full)) => {
                self.update(move |client| client.enlarge(number));
            }
            Command::Watch(number, size) => self.update(move |client| client.watch(number, size)),
            Command::SetMuted(on) => self.update(move |session| session.set_muted(on)),
            Command::SignIn => {
                if let Some(engine) = &self.engine {
                    engine.sign_in();
                }
            }
            Command::RemoveMember(user) => {
                self.update(move |session| session.remove_member(user));
            }
            Command::WatchMembers(on) => self.update(move |session| session.watch_members(on)),
            Command::CancelInvite(code) => {
                self.update(move |session| session.cancel_invite(&code));
            }
            Command::Block {
                user,
                name,
                blocked,
            } => self.update(move |client| client.block(user, &name, blocked)),
            Command::Report {
                channel,
                user,
                number,
                text,
                files,
                reason,
            } => self.update(move |client| {
                client.report(&channel, user, number, (&text, &files), &reason);
            }),
            Command::Erase { channel, number } => {
                self.update(move |client| client.erase(&channel, number));
            }
            Command::WatchChannel(channel) => {
                self.update(move |client| client.watch_channel(channel.as_deref()));
            }
            Command::Invite {
                people,
                channel,
                history,
            } => self.update(move |client| client.create_invite(people, &channel, history)),
            Command::SetInviting(inviting) => {
                self.update(move |client| client.set_inviting(&inviting));
            }
            Command::CreateChannel {
                server,
                name,
                private,
            } => self.update(move |client| {
                if client.state().server == server {
                    client.create_channel(&name, private);
                }
            }),
            Command::SetChannel {
                name,
                private,
                inviting,
            } => self.update(move |client| client.set_channel(&name, private, &inviting)),
            Command::RemoveChannel(name) => {
                self.update(move |client| client.remove_channel(&name));
            }
            Command::Revoke { channel, user } => {
                self.update(move |client| client.revoke(&channel, user));
            }
            Command::DismissInvite => self.update(|session| session.dismiss_invite()),
            Command::SetCaptions(on) => {
                // Also after connecting again.
                self.args.captions = on;
                self.update(move |session| session.set_captions(on));
            }
        }
    }

    fn open_door(&self) -> Option<Door> {
        let knocks = self.knocks.clone();
        let knocked = move || {
            let _ = knocks.unbounded_send(());
        };
        let door = self.args.door().and_then(|it| Door::open(it, knocked));
        door.inspect_err(|err| eprintln!("starting again will not show the window: {err:#}"))
            .ok()
    }

    /// Opens the browser if that is what connecting takes.
    fn sign_in(&mut self, update: &Update) {
        let (Update::State(state, _), Some(engine)) = (update, &self.engine) else {
            return;
        };
        match state.status {
            Status::Online => self.sign_in = false,
            Status::SignIn(_) if std::mem::take(&mut self.sign_in) => engine.sign_in(),
            _ => {}
        }
    }

    /// Keeps the server for the next time, unless it was a mistake.
    fn remember(&mut self, update: &Update) {
        let Update::State(state, _) = update else {
            return;
        };
        if state.home_denied {
            if self.last.as_ref().is_some_and(|(url, _)| {
                self.args
                    .url
                    .as_deref()
                    .is_some_and(|home| parse_server(home).0 == *url)
            }) {
                self.save_room(None);
            }
            return;
        }
        if self
            .args
            .url
            .as_deref()
            .is_none_or(|url| parse_server(url).0 != state.server)
        {
            return;
        }
        if !state.is_admitted() || state.is_guest {
            if self
                .last
                .as_ref()
                .is_some_and(|(server, _)| *server == state.server)
            {
                self.save_room(None);
            }
            return;
        }
        if !state.is_online()
            || !state.channels_ready
            || state.preview.is_some()
            || beamspeak_core::room_record((&state.server, "")).is_none()
        {
            return;
        }
        if let Some(server) = self.arriving.take_if(|it| *it == state.server)
            && let Err(err) = self.args.save_server(&server)
        {
            eprintln!("cannot remember the server: {err:#}");
        }
        let channel = ordinary_channel(state);
        if !self
            .last
            .as_ref()
            .is_some_and(|(url, scope)| url == &state.server && scope == channel)
        {
            self.save_room(Some((&state.server, channel)));
        }
    }

    fn save_room(&mut self, room: Option<(&str, &str)>) {
        if let Err(err) = self
            .args
            .profile()
            .and_then(|profile| profile.save_last_room(room))
        {
            eprintln!("cannot remember the room: {err:#}");
        }
        self.last = room.map(|(server, channel)| (server.to_owned(), channel.to_owned()));
    }

    fn visit_in_3d(&self) -> Result<()> {
        let mut client = process::Command::new(client_in_3d().context("it is not installed")?);
        // Any invite was used.
        client.arg(parse_server(self.args.url.as_deref().unwrap_or_default()).0);
        if let Some(identity) = &self.args.identity {
            client.arg("--identity").arg(identity);
        }
        let mut child = client.spawn()?;
        // Nobody else would, once it ends.
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    fn connect(&mut self, args: ClientArgs) {
        let room = self
            .resume
            .take()
            .filter(|(url, _)| Some(url) == args.url.as_ref());
        self.sign_in = room.is_none();
        self.last = args.profile().ok().and_then(|profile| profile.last_room());
        // Lets go of the sound devices before they are opened again.
        self.engine = None;
        let identity = self
            .identity
            .clone()
            .expect("identity loaded before connecting");
        let mut config = args.config(identity, None);
        config.audio = SystemAudio::with_microphone(self.microphone.subscribe());
        match Engine::start(config) {
            Ok(engine) => {
                if let Some((_, channel)) = room.filter(|it| !it.1.is_empty()) {
                    engine.update(move |client| client.join(&channel));
                }
                self.report(state(&engine));
                self.report(Update::Pictures(engine.pictures.clone()));
                self.engine = Some(engine);
            }
            Err(err) => self.report(Update::Problem(format!("{err:#}"))),
        }
    }

    fn voice_place(&self) -> Option<(String, String)> {
        self.engine.as_ref()?.voice.borrow().voice_place()
    }

    fn choose(&mut self, choice: Choosing) {
        self.choosing = Some((choice, self.voice_place()));
    }

    fn share(&self, chosen: Result<Option<Capture>, String>, place: Option<(String, String)>) {
        match chosen {
            // Those who are there now may be others.
            Ok(Some(_)) if self.voice_place() != place => {
                let why = "You went elsewhere meanwhile.".into();
                self.report(Update::ShareProblem(why));
            }
            Ok(Some(capture)) => {
                if let Some(engine) = &self.engine {
                    engine.remote().share(capture);
                }
            }
            Ok(None) => {}
            Err(why) => self.report(Update::ShareProblem(why)),
        }
    }

    fn update(&self, change: impl FnOnce(&mut beamspeak_core::Client) + Send + 'static) {
        if let Some(engine) = &self.engine {
            engine.update(change);
        }
    }

    fn report(&self, update: Update) {
        let _ = self.updates.unbounded_send(update);
    }
}

fn ordinary_channel(state: &State) -> &str {
    if is_direct(&state.channel) || state.channel.starts_with("inbox/") || state.closed.is_some() {
        ""
    } else {
        &state.channel
    }
}

fn state(engine: &Engine) -> Update {
    let (state, voice) = (engine.state.borrow(), engine.voice.borrow());
    Update::State(Box::new(state.clone()), Box::new(voice.clone()))
}

async fn chosen(
    choosing: &mut Option<(Choosing, Option<(String, String)>)>,
) -> (Result<Option<Capture>, String>, Option<(String, String)>) {
    let Some((choice, _)) = choosing else {
        return std::future::pending().await;
    };
    let chosen = choice.await;
    (chosen, choosing.take().and_then(|it| it.1))
}

/// Waits for the engine to have something to say.
async fn news(engine: &mut Option<Engine>) -> Update {
    let Some(engine) = engine else {
        return std::future::pending().await;
    };
    loop {
        tokio::select! {
            Some(talk) = engine.chat.recv() => return Update::Talk(talk),
            Some(object) = engine.objects.recv() => {
                if (&*object.scope, &*object.name) == (CHANNEL, LAYOUT)
                    && let Ok(layout) = Layout::parse(&object.value)
                {
                    return Update::Servers(layout, object.writable);
                }
            }
            Ok(()) = engine.state.changed() => return state(engine),
            Ok(()) = engine.voice.changed() => return state(engine),
            Ok(()) = engine.phone.changed() => {
                return Update::Phone(engine.phone.borrow().clone().map(Box::new));
            }
            else => std::future::pending().await,
        }
    }
}
