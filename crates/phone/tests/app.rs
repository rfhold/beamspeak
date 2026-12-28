//! Two phones on a real server. Only the microphones, the speakers and speech
//! recognition are pretend.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use beamspeak_core::{Identity, hex};
use beamspeak_phone::{Listener, Phone, Problem, Relation, Screen, Sound, SoundLine, Speech};
use beamspeak_relay::Rules;
use beamspeak_server::Server;
use beamspeak_voice::{FRAME, FRAME_SAMPLES, tone};
use tokio::time::sleep;

#[derive(Default)]
struct Devices {
    hz: f64,
    recording: Arc<AtomicBool>,
    speaker: Mutex<Option<mpsc::Sender<()>>>,
    played: Mutex<Vec<f32>>,
}

impl Sound for Devices {
    fn open_microphone(&self, line: Arc<SoundLine>) -> Result<(), Problem> {
        let (hz, recording) = (self.hz, Arc::clone(&self.recording));
        recording.store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            let mut frame = 0;
            while recording.load(Ordering::Relaxed) {
                line.recorded(tone::frame(frame, hz, 0.3).to_vec());
                frame += 1;
                std::thread::sleep(FRAME);
            }
        });
        Ok(())
    }

    fn close_microphone(&self) {
        self.recording.store(false, Ordering::Relaxed);
    }

    fn open_speaker(&self, line: Arc<SoundLine>) -> Result<(), Problem> {
        let (queue, queued) = mpsc::channel::<()>();
        *self.speaker.lock().unwrap() = Some(queue);
        std::thread::spawn(move || {
            for () in queued {
                std::thread::sleep(FRAME);
                line.played();
            }
        });
        Ok(())
    }

    fn close_speaker(&self) {
        *self.speaker.lock().unwrap() = None;
    }

    fn play(&self, samples: Vec<f32>) {
        assert_eq!(samples.len(), 2 * FRAME_SAMPLES);
        let left = samples.iter().step_by(2);
        self.played.lock().unwrap().extend(left);
        if let Some(queue) = &*self.speaker.lock().unwrap() {
            let _ = queue.send(());
        }
    }
}

struct Parrot;

impl Speech for Parrot {
    fn begin(&self) -> Result<(), Problem> {
        Ok(())
    }

    fn hear(&self, _: Vec<f32>) -> Result<Option<String>, Problem> {
        Ok(Some("a tone".into()))
    }

    fn finish(&self) -> Result<String, Problem> {
        Ok("a tone".into())
    }

    fn cancel(&self) {}
}

struct Bell(AtomicBool);

impl Listener for Bell {
    fn changed(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct User {
    phone: Arc<Phone>,
    devices: Arc<Devices>,
    bell: Arc<Bell>,
}

impl User {
    fn new(directory: &Path, seed: [u8; 32], hz: f64) -> Self {
        let devices = Arc::new(Devices {
            hz,
            ..Default::default()
        });
        let bell = Arc::new(Bell(AtomicBool::new(false)));
        let phone = Phone::new(
            directory.display().to_string(),
            [seed, [9; 32]].concat(),
            Arc::clone(&devices) as Arc<dyn Sound>,
            Some(Arc::new(Parrot)),
            Arc::clone(&bell) as Arc<dyn Listener>,
        );
        Self {
            phone: phone.unwrap(),
            devices,
            bell,
        }
    }

    async fn until(&self, what: &str, mut condition: impl FnMut(&Screen) -> bool) {
        for _ in 0..400 {
            if condition(&self.phone.screen()) {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("no {what}: {:#?}", self.phone.screen());
    }

    async fn reads(&self, text: &str) {
        let what = format!("message {text}");
        self.until(&what, |_| self.phone.log().iter().any(|it| it.text == text))
            .await;
    }

    async fn hears(&self, hz: f64) {
        for _ in 0..40 {
            self.devices.played.lock().unwrap().clear();
            sleep(Duration::from_millis(500)).await;
            let played = self.devices.played.lock().unwrap().clone();
            if tone::rms(&played) > 0.05 && (tone::frequency(&played) - hz).abs() < 20.0 {
                return;
            }
        }
        panic!("cannot hear {hz} Hz: {:#?}", self.phone.screen());
    }

    fn says(&self, text: &str) {
        let place = self.phone.screen().place;
        assert!(self.phone.say(place, text.into()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_phones_write_and_talk() {
    let relay = beamspeak_relay::Config {
        address: "127.0.0.1".parse().unwrap(),
        port: 0,
        workers: 2,
        rules: Rules {
            range: 20.0,
            slots: 8,
        },
    };
    let config = beamspeak_server::Config {
        relay: Some(relay),
        ..Default::default()
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).await;
    let server = server.unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());

    let files = std::env::temp_dir().join(format!("beamspeak-phone-{}", std::process::id()));
    let ann = User::new(&files.join("ann"), [1; 32], 440.0);
    let bob = User::new(&files.join("bob"), [2; 32], 700.0);
    assert!(!ann.phone.screen().connected);
    ann.phone.connect(url.clone(), "Ann".into());
    bob.phone.connect(url.clone(), "Bob".into());
    // Nobody enters a channel without choosing one.
    for user in [&ann, &bob] {
        let at_home = |it: &Screen| it.online && !it.sites[0].rooms.is_empty();
        user.until("first page", at_home).await;
        let screen = user.phone.screen();
        assert!(screen.at_home && screen.place.channel.is_empty());
        assert!(screen.sites[0].rooms.iter().all(|it| !it.shown));
        assert_eq!(
            (&*screen.home_title, screen.book.available),
            ("Home", false)
        );
        user.phone.show(url.clone(), "lobby".into());
        let in_lobby = |it: &Screen| !it.at_home && it.online && it.place.channel == "lobby";
        user.until("lobby", in_lobby).await;
    }
    assert!(ann.bell.0.load(Ordering::Relaxed));
    assert_eq!(ann.phone.screen().recent, std::slice::from_ref(&url));
    let rooms = ann.phone.screen().sites.remove(0).rooms;
    let rooms: Vec<_> = rooms.iter().map(|it| (&*it.name, it.shown)).collect();
    assert_eq!(rooms, [("lobby", true)]);

    // The server may still be letting the other one in.
    sleep(Duration::from_millis(500)).await;
    ann.says("hello");
    bob.reads("hello").await;
    let nobody = |it: &Screen| it.groups.is_empty() && it.voice_count == "Nobody is in voice";
    assert!(nobody(&ann.phone.screen()) && nobody(&bob.phone.screen()));

    // Nothing is kept here, so nobody can delete it, and nobody owns this.
    let line = bob.phone.log().into_iter().find(|it| it.text == "hello");
    let line = line.unwrap();
    assert_eq!(line.author, hex(&Identity::from_seed([1; 32]).public_key()));
    assert!(!line.may_erase);
    assert!(ann.phone.log().iter().all(|it| it.author.is_empty()));
    let place = bob.phone.screen().place;
    bob.phone
        .report(place, line.author.clone(), 0, line.text, "rude".into());
    let refused = |it: &Screen| {
        let log = bob.phone.log();
        it.online && log.iter().any(|it| it.text.contains("take reports"))
    };
    bob.until("word that nobody takes reports", refused).await;
    let block = |blocked| {
        bob.phone
            .block(line.author.clone(), line.name.clone(), blocked);
    };
    block(true);
    let blocked = |it: &Screen| {
        let blocked = &it.book.blocked;
        blocked.len() == 1
            && blocked[0].relation == Relation::Blocked
            && blocked[0].user == line.author
    };
    bob.until("blocked Ann", blocked).await;
    assert!(bob.phone.log().iter().all(|it| it.text != "hello"));
    ann.says("anyone?");
    ann.reads("anyone?").await;
    block(false);
    bob.until("Ann again", |it| it.book.blocked.is_empty())
        .await;
    ann.says("there you are");
    bob.reads("there you are").await;
    assert!(bob.phone.log().iter().all(|it| it.text != "anyone?"));

    // What was meant for one channel does not get to another.
    let lobby = ann.phone.screen().place;
    ann.phone.show(url.clone(), "music".into());
    ann.until("music", |it| it.place.channel == "music").await;
    assert!(!ann.phone.say(lobby, "oops".into()));
    assert!(ann.phone.log().iter().all(|it| it.text != "hello"));
    ann.phone.show(url.clone(), "lobby".into());
    ann.until("lobby", |it| it.place.channel == "lobby" && it.online)
        .await;

    ann.phone.set_captions(true);
    ann.phone.join_voice();
    bob.phone.join_voice();
    ann.until("voice", |it| it.voice.on && it.voice.here).await;
    bob.hears(440.0).await;
    ann.hears(700.0).await;
    let captioned = |it: &Screen| it.captions.iter().any(|it| it.text == "a tone");
    bob.until("captions", captioned).await;

    ann.phone.set_muted(true);
    let ann_is_muted = |it: &Screen| {
        let mut people = it.groups.iter().flat_map(|it| &it.people);
        people.any(|it| !it.is_me && it.muted)
    };
    bob.until("sign that Ann is muted", ann_is_muted).await;

    // The first page is a look away from the channel, which stays open.
    ann.phone.show_home();
    ann.until("first page", |it| {
        it.at_home && it.voice.on && !it.voice.here
    })
    .await;
    assert!(ann.phone.log().is_empty());
    let place = ann.phone.screen().place;
    ann.phone.say(place, "to nobody".into());
    ann.phone.show(url.clone(), "lobby".into());
    ann.until("lobby", |it| !it.at_home && it.voice.here).await;
    assert!(ann.phone.log().iter().all(|it| it.text != "to nobody"));
    ann.phone.leave_voice();
    ann.until("silence", |it| !it.voice.on).await;
    assert!(!ann.devices.recording.load(Ordering::Relaxed));

    ann.phone.close_channel();
    ann.until("first page", |it| it.at_home && it.online).await;
    ann.phone.disconnect();
    ann.until("first page", |it| !it.connected).await;
    let again = User::new(&files.join("ann"), [1; 32], 0.0).phone.screen();
    assert_eq!((&*again.alias, &again.recent), ("Ann", &vec![url]));
    assert!(!files.join("ann/identity.key").exists());
    std::fs::remove_dir_all(files).unwrap();
}

#[test]
fn rejects_malformed_device_keys() {
    for length in [0, 31, 32, 33, 63, 65] {
        let result = Phone::new(
            ".".into(),
            vec![1; length],
            Arc::new(Devices::default()),
            None,
            Arc::new(Bell(AtomicBool::new(false))),
        );
        assert!(result.is_err());
    }
}
