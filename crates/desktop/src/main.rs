//! Text and voice channels in a window.

mod mic_check;

use anyhow::Result;
use beamspeak_core::{Identity, hex};
use beamspeak_desktop::{Command, Icons, Start, Update};
use beamspeak_native::Engine;
use beamspeak_native::cli::{ClientArgs, DEFAULT_SERVER};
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

    /// Channels to list. The first is joined on connecting.
    #[arg(long, value_delimiter = ',', default_value = "lobby,general,music")]
    channels: Vec<String>,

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
    let start = Start {
        connect: args.client.url.is_some(),
        direct_voice: args.client.direct_voice,
        through: args.client.through.clone(),
        server: args.client.url.as_deref().unwrap_or(DEFAULT_SERVER).into(),
        channels: args.channels,
    };
    let app = gpui_kit::application().with_assets(Icons);
    app.run(move |cx| {
        let (command_sender, commands) = unbounded();
        let (updates, update_receiver) = unbounded();
        let client = Client {
            args: args.client,
            identity,
            engine: None,
            updates,
        };
        cx.spawn(async |_| client.run(commands).await).detach();
        beamspeak_desktop::open(cx, start, command_sender, update_receiver);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
    Ok(())
}

/// Connects the window to an engine, one per server visited.
struct Client {
    args: ClientArgs,
    identity: Identity,
    engine: Option<Engine>,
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
                update = news(&mut self.engine) => self.report(update),
            }
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Connect {
                server,
                channel,
                through,
                direct_voice,
            } => {
                let args = ClientArgs {
                    url: Some(server),
                    through,
                    direct_voice,
                    ..self.args.clone()
                };
                self.connect(args, channel);
            }
            Command::Disconnect => self.engine = None,
            Command::Join(channel) => self.update(move |session| session.join(&channel)),
            Command::Say(text) => self.update(move |session| session.say(&text)),
            Command::SetVoice(on) => self.update(move |session| session.set_voice(on)),
            Command::SetMuted(on) => self.update(move |session| session.set_muted(on)),
            Command::SetCaptions(on) => {
                // Also after connecting again.
                self.args.captions = on;
                self.update(move |session| session.set_captions(on));
            }
        }
    }

    fn connect(&mut self, args: ClientArgs, channel: String) {
        // Lets go of the sound devices before they are opened again.
        self.engine = None;
        match Engine::start(args.config(self.identity.clone(), None)) {
            Ok(engine) => {
                engine.update(move |session| session.join(&channel));
                self.report(Update::State(engine.state.borrow().clone()));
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

/// Waits for the engine to have something to say.
async fn news(engine: &mut Option<Engine>) -> Update {
    let Some(engine) = engine else {
        return std::future::pending().await;
    };
    tokio::select! {
        Some(chat) = engine.chat.recv() => Update::Chat(chat),
        Ok(()) = engine.state.changed() => {
            Update::State(engine.state.borrow_and_update().clone())
        }
        else => std::future::pending().await,
    }
}
