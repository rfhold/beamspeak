//! A participant without a user interface or sound card, for testing other
//! clients. Sends a tone and prints what it hears once per second.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use beamspeak_core::{Entry, Identity, Member, ShareKind, ShareSize, Status, Talk};
use beamspeak_native::synthetic::{ToneAudio, color, play};
use beamspeak_native::{Capture, Config, Engine};
use beamspeak_voice::proximity::{Falloff, Pose};
use beamspeak_voice::vad::VoiceGate;
use clap::Parser;
use tokio::time::{interval, sleep};

#[derive(Parser)]
struct Args {
    #[arg(default_value = "ws://127.0.0.1:8080")]
    url: String,
    /// Open this server through the one at `url`.
    #[arg(long)]
    open: Option<String>,
    #[arg(long, default_value = "lobby")]
    channel: String,
    /// Tone to send; 0 sends nothing.
    #[arg(long, default_value_t = 440.0)]
    hz: f64,
    #[arg(long, default_value_t = 20)]
    seconds: u64,
    /// Use voice even without a relay.
    #[arg(long)]
    direct_voice: bool,
    /// Use the browser to sign in, if the server wants that.
    #[arg(long)]
    sign_in: bool,
    /// Say this whenever someone arrives.
    #[arg(long)]
    greet: Option<String>,
    /// Say this whenever someone arrives, but briefly.
    #[arg(long)]
    utter: Option<String>,
    /// Be in voice with the microphone off.
    #[arg(long)]
    muted: bool,
    /// Share a green window with a tone in it.
    #[arg(long)]
    share: bool,
    /// Watch whatever others share.
    #[arg(long)]
    watch: bool,
    /// Use proximity voice, standing at `X,Z`.
    #[arg(long, value_parser = parse_place, allow_hyphen_values = true)]
    at: Option<Pose>,
}

fn parse_place(text: &str) -> Result<Pose> {
    let (x, z) = text.split_once(',').context("expected X,Z")?;
    Ok(Pose::at([x.parse()?, 0.0, z.parse()?]))
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let (audio, recorder) = ToneAudio::new(args.hz);
    let falloff = Falloff {
        near: 2.0,
        far: 20.0,
    };
    let mut engine = Engine::start(Config {
        alias: String::new(),
        url: args.url,
        identity: Identity::generate()?,
        pass: None,
        audio: Box::new(audio),
        recognizer: None,
        captions: false,
        gate_db: VoiceGate::DEFAULT_DB,
        rings: false,
        direct_voice: args.direct_voice,
        hearing: args.at.is_some().then_some(falloff.into()),
    })?;
    engine.update(move |session| {
        if let Some(pose) = args.at {
            session.set_pose(pose);
        }
        match &args.open {
            Some(url) => session.show(url, &args.channel),
            None => session.join(&args.channel),
        }
        session.set_muted(args.muted);
        session.set_voice(true);
    });

    let run = async {
        let mut members = BTreeMap::new();
        let mut linked = 0;
        let mut to_share = args.share;
        let mut status = Status::Connecting;
        let mut second = interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = second.tick() => {
                    let heard = recorder.take();
                    let (hz, left, right) = (heard.hz, heard.left, heard.right);
                    println!("heard hz={hz:.1} left={left:.4} right={right:.4}");
                    for (number, image) in &engine.pictures.borrow().others {
                        let [blue, green, red] = color(image);
                        let (width, height) = (image.width, image.height);
                        println!("sees {number} {width}x{height} {red},{green},{blue}");
                    }
                }
                Some(Talk::Chat(chat)) = engine.chat.recv() => match chat.entry {
                    Entry::Message { name, text, .. } => println!("chat {name}: {text}"),
                    Entry::Notice(text) => println!("notice {text}"),
                },
                Ok(()) = engine.state.changed() => {
                    let state = engine.state.borrow_and_update().clone();
                    if state.status != status {
                        println!("status {}", state.status);
                        if state.status == Status::Online {
                            println!("me {}", state.id);
                        }
                        if args.sign_in && matches!(state.status, Status::SignIn(_)) {
                            engine.sign_in();
                        }
                        status = state.status.clone();
                    }
                    if state.can_share && state.in_voice && std::mem::take(&mut to_share) {
                        let (film, capture) = Capture::new(ShareKind::Window, true);
                        play(film, (1280, 720), [60, 180, 40], 700.0);
                        engine.remote().share(capture);
                    }
                    if args.watch {
                        for (share, _) in state.shown().filter(|it| it.0.watching.is_none()) {
                            let number = share.number;
                            engine.update(move |client| client.watch(number, Some(ShareSize::Full)));
                        }
                    }
                    if print_changes(&state.id, &members, &state.members) {
                        let (greeting, words) = (args.greet.clone(), args.utter.clone());
                        engine.update(move |client| {
                            greeting.inspect(|text| client.say(text));
                            words.inspect(|text| client.utter(text));
                        });
                    }
                    if state.voices_connected() != linked {
                        linked = state.voices_connected();
                        println!("linked {linked}");
                    }
                    members = state.members;
                }
            }
        }
    };
    tokio::select! {
        () = run => {}
        () = sleep(Duration::from_secs(args.seconds)) => {}
    }
    Ok(())
}

/// Returns whether anyone arrived.
fn print_changes(
    me: &str,
    before: &BTreeMap<String, Member>,
    after: &BTreeMap<String, Member>,
) -> bool {
    let mut arrivals = false;
    for (id, member) in after {
        let name = &member.name;
        if !before.contains_key(id) {
            arrivals = true;
            println!("joined {name} me={me} them={id}");
        }
        if let Some(remark) = &member.remark
            && !remark.kept
            && before.get(id).and_then(|it| it.remark.as_ref()) != Some(remark)
        {
            println!("remark {name}: {}", remark.text);
        }
    }
    arrivals
}
