//! Talks while servers come and go, and then checks that a channel has kept
//! everything that anyone saw, once and in order. The server's owner has to be
//! the key that `--key` prints.

use std::collections::VecDeque;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use beamspeak_core::{Earlier, Entry, Identity, Limit, Status, Talk, hex};
use beamspeak_native::synthetic::ToneAudio;
use beamspeak_native::{Config, Engine};
use beamspeak_voice::vad::VoiceGate;
use tokio::time::{Instant, interval, sleep, timeout};

/// Unless `BEAMSPEAK_URL` says otherwise.
const URL: &str = "ws://localhost:18870";

fn start(identity: Identity, hz: f64) -> Result<Engine> {
    let engine = Engine::start(Config {
        alias: String::new(),
        url: std::env::var("BEAMSPEAK_URL").unwrap_or(URL.into()),
        identity,
        pass: None,
        audio: Box::new(ToneAudio::new(hz).0),
        recognizer: None,
        captions: false,
        gate_db: VoiceGate::DEFAULT_DB,
        rings: false,
        direct_voice: false,
        hearing: None,
    })?;
    engine.update(|client| client.join("lobby"));
    Ok(engine)
}

fn number(entry: Entry) -> Option<u64> {
    match entry {
        Entry::Message { text, .. } => text.parse().ok(),
        Entry::Notice(text) => {
            println!("notice {text}");
            None
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let owner = Identity::from_seed([7; 32]);
    let argument = std::env::args().nth(1).context("--key or seconds")?;
    if argument == "--key" {
        println!("{}", hex(&owner.public_key()));
        return Ok(());
    }
    let end = Instant::now() + Duration::from_secs(argument.parse()?);
    let mut engine = start(owner.clone(), 440.0)?;
    engine.update(|client| client.set_voice(true));
    let online = engine.state.wait_for(|state| state.keep.is_some());
    timeout(Duration::from_secs(10), online).await??;
    engine.update(|client| client.set_keep(Limit::Forever));
    let kept = |limit: Option<Limit>| limit == Some(Limit::Forever);
    let kept = engine.state.wait_for(|it| kept(it.keep.map(|it| it.limit)));
    timeout(Duration::from_secs(10), kept).await??;

    let mut seen = Vec::new();
    let mut said = 0u64;
    let mut last = Instant::now();
    let mut often = interval(Duration::from_millis(200));
    while Instant::now() < end {
        tokio::select! {
            _ = often.tick() => {
                if engine.state.borrow().status == Status::Online {
                    said += 1;
                    let text = said.to_string();
                    engine.update(move |client| client.say(&text));
                }
            }
            Some(Talk::Chat(chat)) = engine.chat.recv() => if let Some(number) = number(chat.entry) {
                let gap = last.elapsed().as_secs_f32();
                if gap > 1.0 {
                    println!("nothing for {gap:.1} s before {number}");
                }
                last = Instant::now();
                seen.push(number);
            }
        }
    }
    ensure!(
        last.elapsed() < Duration::from_secs(2),
        "it ended in silence"
    );
    ensure!(
        seen.is_sorted_by(|a, b| a < b),
        "twice or out of order: {seen:?}"
    );
    drop(engine);

    let mut late = start(owner, 0.0)?;
    let mut kept = VecDeque::new();
    let collect = async {
        while kept.front() != seen.first() {
            tokio::select! {
                Some(Talk::Chat(chat)) = late.chat.recv() => {
                    if let Some(number) = number(chat.entry) {
                        if chat.earlier { kept.push_front(number) } else { kept.push_back(number) }
                    }
                }
                () = sleep(Duration::from_millis(100)) => {
                    if late.state.borrow().earlier == Earlier::More {
                        late.update(|client| client.load_earlier());
                    }
                }
            }
        }
    };
    let in_time = timeout(Duration::from_secs(20), collect).await.is_ok();
    let missing: Vec<_> = seen.iter().filter(|it| !kept.contains(it)).collect();
    ensure!(in_time && missing.is_empty(), "not kept: {missing:?}");
    ensure!(
        kept.iter().is_sorted_by(|a, b| a < b),
        "kept wrongly: {kept:?}"
    );
    // Only an answer to the last words can have come too late.
    let newest = seen.last().context("nothing was said")?;
    let missed: Vec<_> = kept.iter().filter(|it| !seen.contains(it)).collect();
    ensure!(
        missed.iter().all(|it| *it > newest),
        "never shown: {missed:?}"
    );
    println!("said {said}, saw {}, kept {}", seen.len(), kept.len());
    Ok(())
}
