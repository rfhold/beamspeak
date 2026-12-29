//! A disposable loopback server for exercising store review without passkeys.

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use beamspeak_accounts::review;
use beamspeak_core::{
    ContactAction, Entry, Identity, Limit, Relation, Talk, connection_address, is_direct,
};
use beamspeak_native::{Audio, Engine, Microphone, Speaker};
use beamspeak_server::{Config, Server, Trust, gateway};
use beamspeak_voice::{FRAME, MonoFrame, StereoFrame, tone};
use clap::Parser;
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

const WELCOME: &str = "Welcome! I’m a test client. Accept my contact request under Contacts, \
                       then message me privately or call to hear a short tone.";

#[derive(Parser)]
struct Options {
    /// Port on 127.0.0.1 for the chat server.
    #[arg(long, default_value_t = 18910, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    /// Stop the whole exercise after this many seconds, at most one day.
    #[arg(long, default_value_t = 3600, value_parser = clap::value_parser!(u64).range(1..=86400))]
    seconds: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    let options = Options::parse();
    let web_dir = Path::new("target/web");
    ensure!(web_dir.join("index.html").is_file(), "run `just web` first");
    serve(options, web_dir, |server, browser, accounts, file| {
        println!("Server: {server}");
        println!("Browser: {browser}");
        println!("Accounts: {accounts}");
        println!("Review code file: {}", file.display());
    })
    .await
}

async fn serve(
    options: Options,
    web_dir: &Path,
    ready: impl FnOnce(&str, &str, &str, &Path),
) -> Result<()> {
    let lifetime = Duration::from_secs(options.seconds);
    let deadline = tokio::time::Instant::now() + lifetime;
    let local = Ipv4Addr::LOCALHOST;
    let chat = SocketAddr::from((local, options.port));
    let url = format!("ws://{chat}");
    let auth = TcpListener::bind((local, 0)).await?;
    let web = TcpListener::bind((local, 0)).await?;
    let auth_port = auth.local_addr()?.port();
    let robin = Identity::generate()?;
    let moderator = Identity::generate()?;
    let review = review::start(
        auth_port,
        options.port,
        robin.public_key(),
        moderator.public_key(),
        lifetime,
    )
    .await?;
    let address = connection_address(&url).context("invalid local server address")?;
    let server = Server::bind(
        chat,
        Config {
            trust: Trust::Only {
                keys: Default::default(),
                issuers: vec![review.issuer],
            },
            addresses: vec![address.clone()],
            accounts: format!("http://localhost:{auth_port}"),
            owners: [review.moderator].into(),
            max_clients: Some(32),
            refused_words: ["filtertest".into()].into(),
            store: Some(beamspeak_store::Store::memory()?),
            gateway: Some(gateway::Config {
                neighbors: vec![url.clone()],
                address: local.into(),
                port: 0,
            }),
            trusted_gateways: Some(vec![address]),
            relay: Some(beamspeak_relay::Config {
                address: local.into(),
                port: 0,
                workers: 1,
                rules: beamspeak_relay::Rules {
                    range: 20.0,
                    slots: 8,
                },
            }),
            ..Config::default()
        },
    )
    .await?;

    let pages = axum::Router::new().fallback_service(ServeDir::new(web_dir).precompressed_gzip());
    let web_url = format!("http://{}/", web.local_addr()?);
    let mut tasks = tokio::task::JoinSet::<Result<()>>::new();
    tasks.spawn(async move { Ok(axum::serve(auth, review.app).await?) });
    tasks.spawn(async move { Ok(axum::serve(web, pages).await?) });
    tasks.spawn(async move {
        server.run().await;
        Ok(())
    });
    let mut robin = sample(&url, "Robin", robin)?;
    let mut moderator = sample(&url, "Moderator", moderator)?;
    let run = async {
        tokio::time::timeout(Duration::from_secs(15), async {
            robin
                .state
                .wait_for(|s| s.is_online() && s.handle == "Robin")
                .await?;
            moderator
                .state
                .wait_for(|s| s.is_online() && s.is_owner && s.keep.is_some_and(|it| it.settled))
                .await?;
            // Whoever comes can read the welcome.
            moderator.update(|c| c.set_keep(Limit::Forever));
            robin
                .state
                .wait_for(|s| s.keep.is_some_and(|it| it.limit == Limit::Forever))
                .await?;
            robin.update(|c| c.say(WELCOME));
            anyhow::Ok(())
        })
        .await
        .context("test clients did not connect")??;
        let mut file = tempfile::Builder::new()
            .prefix("beamspeak-review-")
            .tempfile()?;
        writeln!(file, "{}", review.code)?;
        ready(
            &url,
            &web_url,
            &format!("http://localhost:{auth_port}/"),
            file.path(),
        );
        println!(
            "Synthetic accounts only. Ctrl-C to stop. Lifetime: {} seconds.",
            options.seconds
        );
        tokio::select! {
            result = participate(&mut robin, review.reviewer) => result,
            Some(result) = tasks.join_next() => {
                result??;
                bail!("a local service stopped")
            }
            _ = observe(&mut moderator) => bail!("moderator disconnected"),
        }
    };
    tokio::select! {
        result = run => result,
        _ = tokio::time::sleep_until(deadline) => { println!("Review ended."); Ok(()) }
        stopped = tokio::signal::ctrl_c() => Ok(stopped?),
    }
}

async fn observe(moderator: &mut Engine) {
    while moderator.chat.recv().await.is_some() {
        if !moderator.state.borrow().is_online() {
            break;
        }
    }
}

fn sample(url: &str, name: &str, identity: Identity) -> Result<Engine> {
    connect(url, name, identity, Box::new(TestAudio))
}

fn connect(url: &str, name: &str, identity: Identity, audio: Box<dyn Audio>) -> Result<Engine> {
    let client = Engine::start(beamspeak_native::Config {
        url: url.into(),
        alias: name.into(),
        identity,
        pass: None,
        audio,
        recognizer: None,
        captions: false,
        gate_db: -50.0,
        rings: false,
        direct_voice: false,
        hearing: None,
    })?;
    client.update(|c| c.join("lobby"));
    Ok(client)
}

async fn participate(
    robin: &mut Engine,
    mut current: tokio::sync::watch::Receiver<Option<[u8; 32]>>,
) -> Result<()> {
    let mut reviewer = None;
    let mut scope = String::new();
    let mut has_opened = false;
    loop {
        tokio::select! {
            changed = current.changed() => changed?,
            changed = robin.state.changed() => changed?,
            changed = robin.phone.changed() => {
                changed?;
                let phone = robin.phone.borrow();
                if let Some(state) = phone.as_ref().filter(|s| s.is_online() && s.keep.is_some())
                    && let Some(id) = reviewer
                    && Some(id) == *current.borrow()
                    && robin.state.borrow().directs.get(&state.channel)
                        .is_some_and(|d| d.participants.iter().any(|(user, _)| *user == id))
                {
                    if scope != state.channel {
                        scope.clone_from(&state.channel);
                        robin.update(|c| c.say_direct("This is a test conversation. Try sending a message."));
                    }
                    let calling = state.members.values().any(|m| m.in_voice);
                    if calling != state.in_voice {
                        robin.update(move |c| c.set_call(calling));
                    }
                }
            }
            message = robin.chat.recv() => {
                if let Talk::Chat(chat) = message.context("Robin stopped")?
                    && is_direct(&chat.channel) && !chat.earlier
                    && let Entry::Message { user, .. } = chat.entry
                    && Some(user) == reviewer && reviewer == *current.borrow() && chat.channel == scope
                {
                    robin.update(|c| c.say_direct("I received your message."));
                }
            }
        }
        let state = robin.state.borrow();
        ensure!(state.is_online(), "Robin disconnected");
        // A deleted account's other devices can stay until their passes expire.
        let active = *current.borrow_and_update();
        if reviewer.is_some() && active != reviewer {
            reviewer = None;
            has_opened = false;
            scope.clear();
            robin.update(|c| {
                c.set_call(false);
                c.close_direct();
            });
        }
        let Some(id) = active else {
            continue;
        };
        if reviewer.is_none() {
            reviewer = Some(id);
            robin.update(move |c| c.contact(ContactAction::Ask(id)));
        }
        if !has_opened && state.contacts.relation(&id) == Relation::Contact {
            has_opened = true;
            robin.update(|c| c.open_direct(&["Reviewer".into()]));
        }
    }
}

/// No hardware access or recording. A brief, quiet tone every three seconds.
struct TestAudio;
struct Clock(Instant, u32);

impl Audio for TestAudio {
    fn microphone(&self) -> Result<Box<dyn Microphone>> {
        Ok(Box::new(Clock(Instant::now(), 0)))
    }
    fn speaker(&self) -> Result<Box<dyn Speaker>> {
        Ok(Box::new(Clock(Instant::now(), 0)))
    }
}

impl Speaker for Clock {
    fn wants_frame(&mut self) -> Result<bool> {
        if self.0 > Instant::now() {
            return Ok(false);
        }
        self.0 += FRAME;
        self.1 += 1;
        Ok(true)
    }
    fn play(&mut self, _: &StereoFrame) {}
}

impl Microphone for Clock {
    fn read(&mut self) -> Result<Option<MonoFrame>> {
        if !self.wants_frame()? {
            return Ok(None);
        }
        let amplitude = if self.1 % 150 < 13 { 0.06 } else { 0.0 };
        Ok(Some(tone::frame(0, 500.0, amplitude)))
    }
}

#[cfg(test)]
#[path = "review/tests.rs"]
mod tests;
