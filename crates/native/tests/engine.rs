//! Whole clients talking through a real server and real WebRTC. Only the
//! sound devices are pretend.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use beamspeak_core::{Destination, Entry, Identity, ShareKind, ShareSize, State, Status, Talk};
use beamspeak_native::synthetic::{Heard, Recorder, ToneAudio, color, play};
use beamspeak_native::{Capture, Config, Engine, Order, Pictures, Recognizer, Utterance};
use beamspeak_pass::Issuer;
use beamspeak_relay::Rules;
use beamspeak_server::{Server, Trust};
use beamspeak_voice::proximity::{Falloff, Pose};
use beamspeak_voice::vad::VoiceGate;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const ANY_PORT: &str = "127.0.0.1:0";

/// How voice travels.
#[derive(Clone, Copy, PartialEq)]
enum Voice {
    Relayed { slots: usize },
    Direct,
}

const RELAYED: Voice = Voice::Relayed { slots: 8 };

fn config(voice: Voice) -> beamspeak_server::Config {
    let relay = match voice {
        Voice::Relayed { slots } => Some(beamspeak_relay::Config {
            address: "127.0.0.1".parse().unwrap(),
            port: 0,
            workers: 2,
            rules: Rules { range: 20.0, slots },
        }),
        Voice::Direct => None,
    };
    beamspeak_server::Config {
        video: relay.as_ref().map(|it| (it.address, 0).into()),
        relay,
        ..Default::default()
    }
}

/// "Recognizes" the same in everything.
struct Parrot;

impl Recognizer for Parrot {
    fn begin(&mut self) -> Result<Box<dyn Utterance + '_>> {
        Ok(Box::new(Parrot))
    }
}

impl Utterance for Parrot {
    fn hear(&mut self, _: &[f32]) -> Result<Option<String>> {
        Ok(Some("a tone".into()))
    }

    fn finish(self: Box<Self>) -> Result<String> {
        Ok("a tone".into())
    }
}

async fn serve(addr: &str, voice: Voice) -> (SocketAddr, JoinHandle<()>) {
    let addr = addr.parse().unwrap();
    let server = Server::bind(addr, config(voice)).await.unwrap();
    let addr = server.local_addr().unwrap();
    (addr, tokio::spawn(server.run()))
}

struct User {
    engine: Engine,
    recorder: Recorder,
}

impl User {
    /// Joins voice in the lobby, talking in a tone of `hz`.
    async fn join(server: SocketAddr, hz: f64, falloff: Option<Falloff>) -> Self {
        Self::join_with(server, None, hz, falloff).await
    }

    /// Does so on the server at `far`, which `home` leads to.
    async fn join_through(home: SocketAddr, far: SocketAddr, hz: f64) -> Self {
        Self::join_with(home, Some(far), hz, None).await
    }

    async fn join_with(
        server: SocketAddr,
        far: Option<SocketAddr>,
        hz: f64,
        falloff: Option<Falloff>,
    ) -> Self {
        let (audio, recorder) = ToneAudio::new(hz);
        let engine = Engine::start(Config {
            alias: String::new(),
            url: format!("ws://{server}"),
            identity: Identity::generate().unwrap(),
            pass: None,
            audio: Box::new(audio),
            recognizer: Some(Box::new(Parrot)),
            captions: false,
            gate_db: VoiceGate::DEFAULT_DB,
            rings: false,
            direct_voice: true,
            hearing: falloff.map(Into::into),
        });
        let engine = engine.unwrap();
        engine.update(move |session| {
            session.join("lobby");
            if let Some(far) = far {
                session.show(&format!("ws://{far}"), "lobby");
            }
            session.set_voice(true);
        });
        let mut user = User { engine, recorder };
        user.until(State::is_online).await;
        user
    }

    async fn until(&mut self, condition: impl FnMut(&State) -> bool) {
        let waiting = self.engine.state.wait_for(condition);
        let result = timeout(Duration::from_secs(20), waiting).await.is_ok();
        assert!(result, "timed out: {:#?}", self.engine.state.borrow());
    }

    /// Waits until voice is connected to this many others.
    async fn linked_to(&mut self, count: usize) {
        self.until(|state| state.voices_connected() == count).await;
    }

    fn stand_at(&self, x: f32, z: f32) {
        self.engine
            .update(move |session| session.set_pose(Pose::at([x, 0.0, z])));
    }

    /// What comes out of the speakers for a second, once things settle.
    async fn listen(&self) -> Heard {
        sleep(Duration::from_millis(500)).await;
        self.recorder.take();
        sleep(Duration::from_secs(1)).await;
        self.recorder.take()
    }

    async fn assert_hears(&self, hz: f64) -> Heard {
        let heard = self.listen().await;
        assert!((heard.hz - hz).abs() < 5.0, "expected {hz} Hz: {heard:?}");
        assert!(heard.left.max(heard.right) > 0.05, "too quiet: {heard:?}");
        heard
    }

    async fn assert_hears_nothing(&self) {
        let heard = self.listen().await;
        assert!(heard.left.max(heard.right) < 0.001, "{heard:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_keep_a_user_online_and_bring_them_back() {
    let issuer = Issuer::from_seed([5; 32]);
    let trust = Trust::Only {
        keys: Default::default(),
        issuers: vec![issuer.public_key()],
    };
    let config = beamspeak_server::Config {
        trust,
        ..Default::default()
    };
    let server = Server::bind(ANY_PORT.parse().unwrap(), config);
    let server = server.await.unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());

    let identity = Identity::generate().unwrap();
    let user = identity.public_key();
    let pass = |ms| {
        let expires = SystemTime::now() + Duration::from_millis(ms);
        issuer.issue(user, None, &[&url], expires)
    };
    let (audio, recorder) = ToneAudio::new(440.0);
    let engine = Engine::start(Config {
        alias: String::new(),
        url: url.clone(),
        identity,
        pass: Some(pass(1000)),
        audio: Box::new(audio),
        recognizer: None,
        captions: false,
        gate_db: VoiceGate::DEFAULT_DB,
        rings: false,
        direct_voice: false,
        hearing: None,
    });
    let engine = engine.unwrap();
    let mut user = User { engine, recorder };
    user.until(State::is_online).await;

    let renewed = pass(3000);
    user.engine.update(move |session| session.set_pass(renewed));
    let offline = user.until(|state| !state.is_online());
    let early = timeout(Duration::from_secs(2), offline).await;
    assert!(early.is_err(), "the renewal did not count");

    user.until(|state| !state.is_online()).await;
    sleep(Duration::from_millis(500)).await;
    let late = pass(60_000);
    user.engine.update(move |session| session.set_pass(late));
    user.until(State::is_online).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_users_talk_mute_leave_and_return() {
    tokio::join!(
        two_users_talk_mute_leave_and_return_by(RELAYED),
        two_users_talk_mute_leave_and_return_by(Voice::Direct)
    );
}

async fn two_users_talk_mute_leave_and_return_by(voice: Voice) {
    let (server, _task) = serve(ANY_PORT, voice).await;
    let mut alice = User::join(server, 440.0, None).await;
    let mut bob = User::join(server, 1000.0, None).await;
    alice.linked_to(1).await;
    bob.linked_to(1).await;
    tokio::join!(alice.assert_hears(1000.0), bob.assert_hears(440.0));
    bob.until(|state| state.speaking && state.members.values().all(|m| m.speaking))
        .await;

    alice.engine.update(|session| session.say("hi"));
    let message = async {
        loop {
            if let Talk::Chat(chat) = bob.engine.chat.recv().await.unwrap()
                && let Entry::Message { text, .. } = chat.entry
            {
                return text;
            }
        }
    };
    let text = timeout(Duration::from_secs(5), message).await;
    assert_eq!(text.unwrap(), "hi");

    alice.engine.update(|session| session.set_muted(true));
    tokio::join!(alice.assert_hears(1000.0), bob.assert_hears_nothing());
    alice.engine.update(|session| session.set_muted(false));
    bob.assert_hears(440.0).await;

    alice.engine.update(|session| session.set_voice(false));
    bob.assert_hears_nothing().await;
    alice.engine.update(|session| session.set_voice(true));
    bob.linked_to(1).await;
    bob.assert_hears(440.0).await;

    alice.engine.update(|session| session.join("elsewhere"));
    bob.assert_hears_nothing().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn everyone_hears_the_talker_except_the_talker() {
    tokio::join!(
        everyone_hears_the_talker_except_the_talker_by(RELAYED),
        everyone_hears_the_talker_except_the_talker_by(Voice::Direct)
    );
}

async fn everyone_hears_the_talker_except_the_talker_by(voice: Voice) {
    let (server, _task) = serve(ANY_PORT, voice).await;
    let mut a = User::join(server, 0.0, None).await;
    let mut b = User::join(server, 0.0, None).await;
    let mut talker = User::join(server, 600.0, None).await;
    for user in [&mut a, &mut b, &mut talker] {
        user.linked_to(2).await;
    }
    tokio::join!(
        a.assert_hears(600.0),
        b.assert_hears(600.0),
        talker.assert_hears_nothing()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn distance_and_direction_shape_the_voice() {
    tokio::join!(
        distance_and_direction_shape_the_voice_by(RELAYED),
        distance_and_direction_shape_the_voice_by(Voice::Direct)
    );
}

async fn distance_and_direction_shape_the_voice_by(voice: Voice) {
    let falloff = Some(Falloff {
        near: 2.0,
        far: 20.0,
    });
    let (server, _task) = serve(ANY_PORT, voice).await;
    let mut alice = User::join(server, 440.0, falloff).await;
    let mut bob = User::join(server, 0.0, falloff).await;
    // Hears whatever reaches it at full volume.
    let mut microphone = User::join(server, 0.0, None).await;
    alice.stand_at(0.0, -2.0);
    bob.stand_at(0.0, 0.0);
    microphone.stand_at(0.0, 0.0);
    for user in [&mut alice, &mut bob, &mut microphone] {
        user.linked_to(2).await;
    }

    let near = bob.assert_hears(440.0).await;
    assert!((near.left / near.right - 1.0).abs() < 0.05, "{near:?}");
    alice.stand_at(8.0, 0.0);
    let right = bob.listen().await;
    assert!(right.right > 5.0 * right.left, "{right:?}");
    assert!((0.005..near.right / 2.0).contains(&right.right));

    // Out of range, the voice is not even sent.
    alice.stand_at(50.0, 0.0);
    tokio::join!(
        bob.assert_hears_nothing(),
        microphone.assert_hears_nothing()
    );
    alice.stand_at(0.0, -2.0);
    tokio::join!(bob.assert_hears(440.0), microphone.assert_hears(440.0));
}

fn is_near(color: [u8; 3], wanted: [u8; 3]) -> bool {
    std::iter::zip(color, wanted).all(|(a, b)| a.abs_diff(b) < 12)
}

impl User {
    async fn sees(&mut self, what: &str, condition: impl FnMut(&Pictures) -> bool) {
        let waiting = self.engine.pictures.wait_for(condition);
        let result = timeout(Duration::from_secs(20), waiting).await.is_ok();
        assert!(result, "never saw {what}");
    }

    /// The number of what someone else shares.
    async fn offered(&mut self, kind: ShareKind) -> u32 {
        let find = |state: &State| {
            let mut shown = state.shown();
            shown.find(|it| it.0.kind == kind).map(|it| it.0.number)
        };
        self.until(|state| find(state).is_some()).await;
        find(&self.engine.state.borrow()).unwrap()
    }

    fn watch(&self, number: u32, size: Option<ShareSize>) {
        self.engine.update(move |client| client.watch(number, size));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn people_see_and_hear_what_others_share() {
    const RED: [u8; 3] = [40, 30, 200];
    const GREEN: [u8; 3] = [60, 180, 40];
    let (server, _task) = serve(ANY_PORT, RELAYED).await;
    let mut alice = User::join(server, 0.0, None).await;
    let mut bob = User::join(server, 0.0, None).await;
    let mut eve = User::join(server, 0.0, None).await;
    for user in [&mut alice, &mut bob, &mut eve] {
        user.linked_to(2).await;
    }

    let (film, capture) = Capture::new(ShareKind::Window, true);
    let window = play(film, (1280, 720), RED, 700.0);
    alice.engine.remote().share(capture);
    alice.sees("her own", |it| it.own.contains_key(&0)).await;
    let number = bob.offered(ShareKind::Window).await;
    assert!(bob.engine.pictures.borrow().others.is_empty());

    bob.watch(number, Some(ShareSize::Full));
    bob.sees("the window", |it| {
        let image = it.others.get(&number);
        image.is_some_and(|it| (it.width, it.height) == (1280, 720) && is_near(color(it), RED))
    })
    .await;
    alice
        .until(|state| state.sharing().any(|it| it.watchers.len() == 1))
        .await;
    tokio::join!(bob.assert_hears(700.0), eve.assert_hears_nothing());

    // Someone else gets a small one, without its sound.
    eve.offered(ShareKind::Window).await;
    eve.watch(number, Some(ShareSize::Small));
    eve.sees("a small one", |it| {
        let image = it.others.get(&number);
        image.is_some_and(|it| (it.width, it.height) == (320, 180) && is_near(color(it), RED))
    })
    .await;
    tokio::join!(bob.assert_hears(700.0), eve.assert_hears_nothing());

    // A second one, from someone who watches.
    let (film, capture) = Capture::new(ShareKind::Camera, false);
    let camera = play(film, (640, 480), GREEN, 0.0);
    eve.engine.remote().share(capture);
    let second = bob.offered(ShareKind::Camera).await;
    bob.watch(second, Some(ShareSize::Full));
    bob.sees("both", |it| {
        let is = |number, wanted| {
            let image = it.others.get(&number);
            image.is_some_and(|it| is_near(color(it), wanted))
        };
        is(number, RED) && is(second, GREEN)
    })
    .await;

    bob.watch(number, None);
    bob.sees("only the camera", |it| {
        !it.others.contains_key(&number) && it.others.contains_key(&second)
    })
    .await;
    bob.assert_hears_nothing().await;

    alice.engine.update(|client| client.stop_share(0));
    alice.sees("nothing", |it| it.own.is_empty()).await;
    window.join().unwrap();
    eve.engine.update(|client| client.set_voice(false));
    camera.join().unwrap();
    bob.sees("nothing", |it| it.others.is_empty()).await;
    bob.until(|state| state.shares.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_ends_with_its_source() {
    let (server, _task) = serve(ANY_PORT, RELAYED).await;
    let mut alice = User::join(server, 0.0, None).await;
    let (film, capture) = Capture::new(ShareKind::Window, false);
    film.show(&[90; 64 * 64 * 4], 64 * 4, (64, 64), Order::Bgra);
    alice.engine.remote().share(capture);
    alice.until(|state| state.sharing().count() == 1).await;
    drop(film);
    alice.until(|state| state.sharing().count() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_survives_a_server_restart() {
    tokio::join!(
        voice_survives_a_server_restart_by(RELAYED),
        voice_survives_a_server_restart_by(Voice::Direct)
    );
}

async fn voice_survives_a_server_restart_by(voice: Voice) {
    let (server, task) = serve(ANY_PORT, voice).await;
    let _alice = User::join(server, 440.0, None).await;
    let mut bob = User::join(server, 0.0, None).await;
    bob.linked_to(1).await;

    task.abort();
    bob.until(|state| matches!(state.status, Status::Offline(_)))
        .await;
    bob.assert_hears_nothing().await;

    let (_, _task) = serve(&server.to_string(), voice).await;
    bob.linked_to(1).await;
    bob.assert_hears(440.0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slots_go_to_whoever_talks_and_change_hands() {
    let (server, _task) = serve(ANY_PORT, Voice::Relayed { slots: 1 }).await;
    let mut listener = User::join(server, 0.0, None).await;
    let mut ann = User::join(server, 440.0, None).await;
    let mut bob = User::join(server, 1000.0, None).await;
    bob.engine.update(|session| session.set_muted(true));
    for user in [&mut listener, &mut ann, &mut bob] {
        user.linked_to(2).await;
    }
    for _ in 0..2 {
        sleep(Duration::from_secs(1)).await;
        listener.assert_hears(440.0).await;
        bob.engine.update(|session| session.set_muted(false));
        ann.engine.update(|session| session.set_muted(true));
        sleep(Duration::from_secs(1)).await;
        listener.assert_hears(1000.0).await;
        listener
            .until(|state| state.members.values().filter(|m| m.speaking).count() == 1)
            .await;
        ann.engine.update(|session| session.set_muted(false));
        bob.engine.update(|session| session.set_muted(true));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn relayed_voice_stays_in_its_channel() {
    let (server, _task) = serve(ANY_PORT, RELAYED).await;
    let mut ann = User::join(server, 440.0, None).await;
    let mut bob = User::join(server, 1000.0, None).await;
    ann.linked_to(1).await;
    bob.linked_to(1).await;
    for user in [&mut ann, &mut bob] {
        user.engine.update(|session| session.join("elsewhere"));
        user.until(|state| state.channel == "elsewhere").await;
        let is_talking = user.engine.state.borrow().in_voice;
        assert!(!is_talking, "voice does not follow by itself");
        user.engine.update(|session| session.set_voice(true));
    }
    tokio::join!(ann.assert_hears(1000.0), bob.assert_hears(440.0));
    ann.engine.update(|session| {
        session.join("lobby");
        session.set_voice(true);
    });
    ann.until(|state| state.channel == "lobby" && state.in_voice)
        .await;
    tokio::join!(ann.assert_hears_nothing(), bob.assert_hears_nothing());
}

/// The user's connection leads to one server, and their voice to another.
#[tokio::test(flavor = "multi_thread")]
async fn voice_and_text_go_through_a_gateway() {
    let (far, _task) = serve(ANY_PORT, RELAYED).await;
    let gateway = beamspeak_server::gateway::Config {
        neighbors: vec![format!("ws://{far}")],
        address: "127.0.0.1".parse().unwrap(),
        port: 0,
    };
    let config = beamspeak_server::Config {
        gateway: Some(gateway),
        ..config(RELAYED)
    };
    let host = Server::bind(ANY_PORT.parse().unwrap(), config);
    let host = host.await.unwrap();
    let host_addr = host.local_addr().unwrap();
    tokio::spawn(host.run());

    let mut there = User::join(far, 440.0, None).await;
    let mut behind = User::join_through(host_addr, far, 1000.0).await;
    there.linked_to(1).await;
    behind.linked_to(1).await;
    tokio::join!(there.assert_hears(1000.0), behind.assert_hears(440.0));
    drop(behind);

    // On a visit.
    let mut visitor = User::join(host_addr, 700.0, None).await;
    let destination = Destination {
        url: format!("ws://{far}"),
        channel: "lobby".into(),
    };
    let visits = BTreeMap::from([(destination, 0.5)]);
    visitor
        .engine
        .update(move |client| client.set_visits(&visits));
    let met = visitor.engine.guests.wait_for(|guests| guests.len() == 1);
    timeout(Duration::from_secs(5), met).await.unwrap().unwrap();
    let heard = visitor.assert_hears(440.0).await;
    let quieter = there.assert_hears(700.0).await;
    assert!((quieter.left / heard.left - 0.5).abs() < 0.1, "{quieter:?}");

    visitor.engine.update(|client| client.set_captions(true));
    there
        .until(|state| {
            let mut remarks = state.members.values().filter_map(|it| it.remark.as_ref());
            remarks.any(|remark| remark.text == "a tone" && remark.spoken)
        })
        .await;
    visitor
        .engine
        .update(|client| client.set_visits(&BTreeMap::new()));
    tokio::join!(visitor.assert_hears_nothing(), there.assert_hears_nothing());
}
