//! Text and voice channels in a window.
// Without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod mic_check;

use std::path::PathBuf;
use std::process;

use anyhow::{Context, Result};
use beamspeak_core::{Identity, Status, hex, parse_server};
use beamspeak_desktop::{Command, Icons, Start, Update};
use beamspeak_native::Engine;
use beamspeak_native::cli::{ClientArgs, DEFAULT_SERVER};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use clap::Parser;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;

/// BeamSpeak desktop client
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Without a server, the window asks for one.
    #[command(flatten)]
    client: ClientArgs,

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
    let identity = args.client.load_identity()?;
    if args.show_key {
        println!("{}", hex(&identity.public_key()));
        return Ok(());
    }
    let recent = args.client.load_servers();
    let start = Start {
        connect: args.client.url.is_some(),
        direct_voice: args.client.direct_voice,
        alias: args.client.load_alias(),
        server: args.client.url.clone().unwrap_or_else(|| {
            let last = recent.first().cloned();
            last.unwrap_or_else(|| DEFAULT_SERVER.into())
        }),
        recent,
        has_3d: client_in_3d().is_some(),
    };
    let app = gpui_kit::application().with_assets(Icons);
    app.run(move |cx| {
        let (command_sender, commands) = unbounded();
        let (updates, update_receiver) = unbounded();
        let client = Client {
            args: args.client,
            identity,
            engine: None,
            sign_in: false,
            arriving: None,
            updates,
        };
        cx.spawn(async |_| client.run(commands).await).detach();
        beamspeak_desktop::open(cx, start, command_sender, update_receiver);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
    Ok(())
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
    identity: Identity,
    engine: Option<Engine>,
    /// Whether connecting includes signing in, because the user just asked for it.
    sign_in: bool,
    /// The server to remember once the user gets in.
    arriving: Option<String>,
    updates: UnboundedSender<Update>,
}

impl Client {
    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        loop {
            tokio::select! {
                command = commands.next() => match command {
                    Some(command) => self.obey(command),
                    None => return,
                },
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
            Command::Disconnect => self.engine = None,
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
            Command::Say(text) => self.update(move |session| session.say(&text)),
            Command::SetKeep(limit) => self.update(move |client| client.set_keep(limit)),
            Command::LoadEarlier => self.update(|client| match client.phone() {
                Some(_) => client.load_earlier_direct(),
                None => client.load_earlier(),
            }),
            Command::SetVoice(on) => self.update(move |session| session.set_voice(on)),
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
                reason,
            } => self.update(move |client| {
                client.report(&channel, user, number, &text, &reason);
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
        if state.is_online()
            && let Some(server) = self.arriving.take_if(|it| *it == state.server)
            && let Err(err) = self.args.save_server(&server)
        {
            eprintln!("cannot remember the server: {err:#}");
        }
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
        self.sign_in = true;
        // Lets go of the sound devices before they are opened again.
        self.engine = None;
        match Engine::start(args.config(self.identity.clone(), None)) {
            Ok(engine) => {
                self.report(state(&engine));
                self.engine = Some(engine);
            }
            Err(err) => self.report(Update::Problem(format!("{err:#}"))),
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

fn state(engine: &Engine) -> Update {
    let (state, voice) = (engine.state.borrow(), engine.voice.borrow());
    Update::State(Box::new(state.clone()), Box::new(voice.clone()))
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
