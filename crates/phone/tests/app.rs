//! Two phones on a real server. Only the microphones, the speakers and speech
//! recognition are pretend.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use beamspeak_core::{Identity, hex};
use beamspeak_phone::{
    FileKind, FileState, Listener, MemberAct, NewFile, Notice, Phone, Problem, Relation, Screen,
    ServerAct, ShareId, ShareSource, Sound, SoundLine, Speech, Watching,
};
use beamspeak_relay::Rules;
use beamspeak_server::Server;
use beamspeak_store::Store;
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

#[derive(Default)]
struct Bell(AtomicBool, Mutex<HashMap<String, FileState>>);

impl Listener for Bell {
    fn changed(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn alert(&self, _: Notice) {}

    fn calm(&self, _: String) {}

    fn file(&self, id: String, state: FileState) {
        self.1.lock().unwrap().insert(id, state);
    }

    fn pictures(&self) {}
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
        let bell = Arc::new(Bell::default());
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

/// A server where people can talk and share.
fn with_voice() -> beamspeak_server::Config {
    let relay = beamspeak_relay::Config {
        address: "127.0.0.1".parse().unwrap(),
        port: 0,
        workers: 2,
        rules: Rules {
            range: 20.0,
            slots: 8,
        },
    };
    beamspeak_server::Config {
        video: Some((relay.address, 0).into()),
        relay: Some(relay),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tower_reads_and_writes_a_channel_without_moving_voice() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("ws://{address}");
    let layout = beamspeak_server::Object {
        scope: beamspeak_tower::CHANNEL.into(),
        name: beamspeak_tower::LAYOUT.into(),
        value: br#"{"floors":[{}]}"#.to_vec(),
        lasts: false,
        owners_only: true,
        everywhere: true,
    };
    let config = beamspeak_server::Config {
        objects: vec![layout],
        store: Some(Store::memory().unwrap()),
        owners: [Identity::from_seed([5; 32]).public_key()].into(),
        gateway: Some(beamspeak_server::gateway::Config {
            neighbors: vec![url.clone()],
            address: address.ip(),
            port: 0,
        }),
        ..with_voice()
    };
    drop(listener);
    let server = Server::bind(address, config).await.unwrap();
    tokio::spawn(server.run());
    let files = std::env::temp_dir().join(format!("beamspeak-tower-{}", std::process::id()));
    let owner = User::new(&files.join("owner"), [5; 32], 0.0);
    owner.phone.connect(url.clone(), "Owner".into());
    owner.until("can create", |s| s.can_create_channel).await;
    assert!(
        owner
            .phone
            .create_channel(url.clone(), "locked".into(), true)
            .is_none()
    );
    owner
        .until("locked channel", |s| {
            s.sites[0]
                .rooms
                .iter()
                .any(|it| it.name == "locked" && it.private)
        })
        .await;
    owner
        .phone
        .watch_members(url.clone(), "locked".into(), true);
    owner
        .until("access", |s| {
            s.members.as_ref().is_some_and(|m| m.private && !m.loading)
        })
        .await;
    owner.phone.create_invite(1, "locked".into(), false);
    owner.until("invite", |s| s.invite.is_some()).await;
    let link = owner.phone.screen().invite.unwrap().link;
    owner.phone.disconnect();
    owner.until("owner disconnected", |s| !s.connected).await;
    let ann = User::new(&files, [4; 32], 440.0);
    let p = &ann.phone;
    assert!(p.tower_frame(0., 0., 1.).is_none());
    p.connect(url.clone(), "Ann".into());
    ann.until("tower layout", |s| s.can_enter_tower).await;
    p.show(url.clone(), "lobby".into());
    ann.until("lobby", |s| s.place.channel == "lobby").await;
    p.set_tower(true);
    ann.until("tower", |s| {
        s.in_tower && s.place.channel == beamspeak_tower::CHANNEL
    })
    .await;
    let frame = p.tower_frame(0., 0., 1.).unwrap();
    assert_eq!(frame.floors, 1);
    p.join_voice();
    ann.until("nearby voice", |s| s.voice.on && s.voice.here)
        .await;
    p.tower_panel(true);
    p.show(url.clone(), "locked".into());
    ann.until("refusal returns to tower with reason", |s| {
        s.place.channel == beamspeak_tower::CHANNEL
            && s.tip
                .as_deref()
                .is_some_and(|it| it.starts_with("Could not open this conversation: "))
    })
    .await;
    p.open_link(link);
    ann.until("preview in tower", |s| s.in_tower && s.preview.is_some())
        .await;
    p.accept_invite();
    ann.until("access without leaving voice", |s| {
        s.in_tower
            && s.voice.on
            && s.preview.is_none()
            && s.sites[0].rooms.iter().any(|it| it.name == "locked")
    })
    .await;
    p.show(url.clone(), "studio".into());
    ann.until("studio beside tower", |s| {
        s.in_tower
            && s.online
            && !s.place.is_private
            && s.place.channel == "studio"
            && s.voice.here
            && s.voice.channel == beamspeak_tower::CHANNEL
    })
    .await;
    ann.says("quiet reading");
    ann.reads("quiet reading").await;
    let before = p.tower_frame(0., 0., 1.).unwrap();
    let covered = p.tower_frame(1., 1., 1.).unwrap();
    assert_eq!(before.focus, covered.focus);
    p.tower_panel(false);
    ann.until("tower again", |s| {
        s.in_tower && s.voice.on && s.place.channel == beamspeak_tower::CHANNEL
    })
    .await;
    p.set_attentive(false);
    p.set_attentive(true);
    p.tower_panel(true);
    p.show(url, "studio".into());
    ann.until("reopened panel", |s| {
        s.place.channel == "studio" && s.online
    })
    .await;
    p.close_channel();
    ann.until("closed panel", |s| {
        s.place.channel == beamspeak_tower::CHANNEL
    })
    .await;
    p.set_tower(false);
    ann.until("back to lobby", |s| {
        !s.in_tower && !s.voice.on && s.place.channel == "lobby"
    })
    .await;
    assert!(p.tower_frame(0., 0., 1.).is_none());
    p.disconnect();
    ann.until("disconnected", |s| !s.connected).await;
    std::fs::remove_dir_all(files).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_manages_access_and_retention_without_switching_targets() {
    let store = Store::memory().unwrap();
    let members = beamspeak_server::Members::open(store.clone(), "")
        .await
        .unwrap();
    let layout = beamspeak_server::Object {
        scope: beamspeak_tower::CHANNEL.into(),
        name: beamspeak_tower::LAYOUT.into(),
        value: br#"{"floors":[{}]}"#.to_vec(),
        lasts: true,
        owners_only: true,
        everywhere: true,
    };
    let config = beamspeak_server::Config {
        members: Some(Arc::new(members)),
        owners: [Identity::from_seed([3; 32]).public_key()].into(),
        store: Some(store),
        objects: vec![layout],
        ..Default::default()
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config)
        .await
        .unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());
    let files = std::env::temp_dir().join(format!("beamspeak-manage-{}", std::process::id()));
    let ann = User::new(&files, [3; 32], 440.0);
    let p = &ann.phone;
    p.connect(url.clone(), "Ann".into());
    ann.until("owner", |s| {
        s.can_manage && s.can_create_channel && s.can_manage_servers
    })
    .await;
    let version = p.screen().layout_version;
    p.change_servers(
        url.clone(),
        version,
        ServerAct::Add {
            name: "Study".into(),
            url: "ws://127.0.0.1:17778".into(),
        },
    );
    p.change_servers(
        url.clone(),
        version,
        ServerAct::Add {
            name: "Unconfirmed edit".into(),
            url: "ws://127.0.0.1:17779".into(),
        },
    );
    ann.until("server added", |s| {
        s.sites.len() == 2 && s.sites[1].name == "Study"
    })
    .await;
    p.change_servers(
        url.clone(),
        version,
        ServerAct::Remove {
            url: p.screen().sites[1].url.clone(),
        },
    );
    ann.until("stale layout refused", |s| {
        s.servers_problem.is_some() && s.sites.len() == 2
    })
    .await;
    let layout = p.screen();
    let slot = layout
        .tower_slots
        .iter()
        .position(|it| it.label.ends_with("Study"))
        .unwrap();
    p.change_servers(
        url.clone(),
        layout.layout_version,
        ServerAct::MoveRoom {
            slot: slot as u32,
            from: 1,
            to: 0,
        },
    );
    ann.until("rooms rearranged", |s| {
        s.tower_slots[slot].rooms == ["music", "general"]
    })
    .await;
    let other = slot ^ 1;
    p.change_servers(
        url.clone(),
        p.screen().layout_version,
        ServerAct::Swap {
            from: slot as u32,
            to: other as u32,
        },
    );
    ann.until("server moved", |s| {
        s.tower_slots[other].label.ends_with("Study")
    })
    .await;

    p.watch_members(url.clone(), "".into(), true);
    let panel = || p.screen().members.unwrap();
    ann.until("roster", |s| {
        s.members
            .as_ref()
            .is_some_and(|m| !m.loading && m.permissions.is_some())
    })
    .await;
    let roster = panel();
    assert!(!roster.people[0].removable);
    let sharing = roster.permissions.as_ref().unwrap().sharing.clone();
    let new_sharing = if sharing == "Nobody" {
        "Members"
    } else {
        "Nobody"
    };
    p.manage(
        roster.clone(),
        MemberAct::Files {
            choice: "Nobody".into(),
        },
    );
    p.manage(
        roster.clone(),
        MemberAct::Sharing {
            choice: new_sharing.into(),
        },
    );
    ann.until("files disabled", |_| {
        let rules = panel().permissions.unwrap();
        rules.files == "Nobody" && rules.sharing == new_sharing
    })
    .await;
    p.manage(
        panel(),
        MemberAct::Inviting {
            policy: "Selected members".into(),
        },
    );
    ann.until("selected inviters", |_| {
        panel().inviting == "Selected members"
    })
    .await;
    p.manage(
        panel(),
        MemberAct::Invite {
            people: 2,
            history: false,
        },
    );
    ann.until("invite", |s| {
        s.invite.is_some() && panel().invites.len() == 1
    })
    .await;
    p.manage(
        panel(),
        MemberAct::Cancel {
            code: panel().invites[0].code.clone(),
        },
    );
    ann.until("cancel", |s| {
        s.invite.is_none() && panel().invites.is_empty()
    })
    .await;
    p.watch_members(url.clone(), "".into(), false);
    ann.until("panel closed", |s| s.members.is_none()).await;

    assert!(
        p.create_channel("other".into(), "den".into(), false)
            .is_some()
    );
    assert!(
        p.create_channel(url.clone(), "lobby".into(), false)
            .is_some()
    );
    p.show(url.clone(), "den".into());
    ann.until("personal channel", |s| {
        s.sites[0]
            .rooms
            .iter()
            .any(|r| r.name == "den" && r.remembered)
            && !s.retention.is_empty()
    })
    .await;
    let before = p.screen();
    p.set_keep(
        before.place.clone(),
        before.keep.clone(),
        "Kept for good".into(),
        false,
    );
    ann.until("keep messages", |s| s.keep == "Kept for good")
        .await;
    ann.says("keep this");
    ann.reads("keep this").await;
    p.set_keep(
        before.place.clone(),
        "Kept for good".into(),
        "Not kept".into(),
        false,
    );
    assert_eq!(p.create_channel(url.clone(), "den".into(), true), None);
    ann.until("listed private channel", |s| {
        s.sites[0]
            .rooms
            .iter()
            .any(|r| r.name == "den" && r.private && !r.remembered)
    })
    .await;
    assert_eq!(p.screen().keep, "Kept for good");
    assert!(p.screen().retention[0].confirmation.is_some());
    assert!(p.create_channel(url.clone(), "den".into(), false).is_some());
    p.watch_members(url.clone(), "den".into(), true);
    ann.until("access", |s| {
        s.members.as_ref().is_some_and(|m| m.private && !m.loading)
    })
    .await;
    p.manage(
        roster,
        MemberAct::Invite {
            people: 1,
            history: false,
        },
    );
    let den = panel();
    p.manage(den.clone(), MemberAct::Entry { private: false });
    p.manage(
        den,
        MemberAct::Inviting {
            policy: "Any member".into(),
        },
    );
    ann.until("open", |_| {
        !panel().private && panel().inviting == "Any member"
    })
    .await;
    assert!(p.screen().invite.is_none());
    ann.reads("keep this").await;
    p.set_keep(
        before.place,
        "Kept for good".into(),
        "Not kept".into(),
        true,
    );
    ann.until("confirmed shorter retention", |s| s.keep == "Not kept")
        .await;
    p.manage(panel(), MemberAct::DeleteChannel);
    ann.until("deleted", |s| {
        s.at_home && s.members.is_none() && s.sites[0].rooms.iter().all(|r| r.name != "den")
    })
    .await;
    p.disconnect();
    ann.until("disconnected", |s| !s.connected).await;
    std::fs::remove_dir_all(files).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn first_foreground_returns_quietly_unless_opening_a_notice_or_after_leave() {
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), with_voice())
        .await
        .unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());
    let files = std::env::temp_dir().join(format!("beamspeak-return-{}", std::process::id()));
    let launch = || User::new(&files, [3; 32], 440.0);
    let first = launch();
    first.phone.connect(url.clone(), "Ann".into());
    first.until("server", |s| s.online).await;
    first.phone.show(url.clone(), "music".into());
    first
        .until("music", |s| s.online && s.place.channel == "music")
        .await;
    first.phone.join_voice();
    first
        .until("recording", |s| {
            s.voice.on && first.devices.recording.load(Ordering::Relaxed)
        })
        .await;
    first.phone.set_attentive(false);
    first.phone.set_attentive(true);
    first.phone.show_home();
    first.until("same voice", |s| s.at_home && s.voice.on).await;
    drop(first);

    let again = launch();
    again.phone.set_attentive(true);
    again
        .until("quiet return", |s| s.online && s.place.channel == "music")
        .await;
    let screen = again.phone.screen();
    assert!(!screen.voice.on && !screen.in_tower && screen.shares.is_empty());
    assert!(!again.devices.recording.load(Ordering::Relaxed));
    drop(again);

    let notice = launch();
    notice.phone.open(url.clone(), "lobby".into());
    notice.phone.set_attentive(true);
    notice
        .until("notification wins", |s| {
            s.online && s.place.channel == "lobby"
        })
        .await;
    notice.phone.disconnect();
    notice.until("left", |s| !s.connected).await;
    drop(notice);
    let left = launch();
    left.phone.set_attentive(true);
    assert!(!left.phone.screen().connected);
    assert_eq!(left.phone.screen().recent, [url]);
    assert!(
        beamspeak_native::Profile::new(files.join("identity.key"))
            .last_room()
            .is_none()
    );
    std::fs::remove_dir_all(files).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn two_phones_write_and_talk() {
    let config = with_voice();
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

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_goes_to_another_phone() {
    let folder = std::env::temp_dir().join(format!("beamspeak-files-{}", std::process::id()));
    let config = beamspeak_server::Config {
        store: Some(Store::memory().unwrap()),
        files: Some(folder.join("server")),
        ..Default::default()
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).await;
    let server = server.unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());
    let ann = User::new(&folder.join("ann"), [1; 32], 440.0);
    let bob = User::new(&folder.join("bob"), [2; 32], 700.0);
    for (user, name) in [(&ann, "Ann"), (&bob, "Bob")] {
        user.phone.connect(url.clone(), name.into());
        user.until("first page", |it| it.online).await;
        assert!(!user.phone.screen().can_attach);
        user.phone.show(url.clone(), "lobby".into());
        user.until("lobby", |it| it.can_attach).await;
    }
    // The server may still be letting the other one in.
    sleep(Duration::from_millis(500)).await;

    assert_eq!(ann.phone.check_file("sea.jpg".into(), 1000), None);
    let problem = ann.phone.check_file("sea.jpg".into(), 1 << 30);
    assert!(problem.unwrap().contains("sea.jpg"));
    // Not really a picture, so nothing is removed from it.
    let data: Vec<u8> = (0..300_000_u32).map(|it| (it % 251) as u8).collect();
    let picture = NewFile {
        name: "sea.jpg".into(),
        media_type: "image/jpeg".into(),
        data: data.clone(),
        preview: Some(vec![7; 1000]),
        width: 1600,
        height: 1200,
        duration_ms: 0,
    };
    let elsewhere = beamspeak_phone::Place::default();
    let nothing = ann.phone.send_files(elsewhere, String::new(), vec![]);
    assert!(!nothing);
    let place = ann.phone.screen().place;
    assert!(ann.phone.send_files(place, String::new(), vec![picture]));
    let arrived = |_: &Screen| bob.phone.log().iter().any(|it| !it.files.is_empty());
    bob.until("the picture", arrived).await;
    ann.until("nothing on its way", |it| it.sending.is_empty())
        .await;
    let line = bob.phone.log().pop().unwrap();
    assert_eq!((&*line.name, &*line.text), ("Ann", ""));
    let file = &line.files[0];
    assert_eq!((file.kind, file.width), (FileKind::Image, 1600));
    assert_eq!((&*file.name, &*file.about), ("sea.jpg", "300 KB"));

    let glimpse = file.glimpse.clone().unwrap();
    assert_ne!(glimpse, file.id);
    for (id, wanted) in [(glimpse, vec![7; 1000]), (file.id.clone(), data)] {
        bob.phone.load_file(id.clone());
        let here = FileState::Here { data: wanted };
        let loaded = |_: &Screen| bob.bell.1.lock().unwrap().get(&id) == Some(&here);
        bob.until("content", loaded).await;
    }
    std::fs::remove_dir_all(folder).unwrap();
}

struct Camera(AtomicBool);

impl ShareSource for Camera {
    fn stop(&self) {
        assert!(!self.0.swap(true, Ordering::Relaxed), "stopped twice");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_shows_another_its_screen() {
    let folder = std::env::temp_dir().join(format!("beamspeak-shares-{}", std::process::id()));
    let config = with_voice();
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).await;
    let server = server.unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());
    let ann = User::new(&folder.join("ann"), [1; 32], 0.0);
    let bob = User::new(&folder.join("bob"), [2; 32], 0.0);
    for (user, name) in [(&ann, "Ann"), (&bob, "Bob")] {
        user.phone.connect(url.clone(), name.into());
        user.until("first page", |it| it.online).await;
        user.phone.show(url.clone(), "lobby".into());
        user.until("lobby", |it| it.place.channel == "lobby").await;
        assert!(!user.phone.screen().can_share);
        user.phone.join_voice();
        user.until("voice", |it| it.can_share).await;
    }

    let camera = Arc::new(Camera(AtomicBool::new(false)));
    let film = ann.phone.share(false, true, Arc::clone(&camera) as _);
    let filming = Arc::clone(&film);
    std::thread::spawn(move || {
        let (width, height) = (640_u32, 360_u32);
        // Green is in the same place in every order.
        let mut pixels = [30, 200, 30, 255].repeat((width * height) as usize);
        for frame in 0.. {
            let length = pixels.len() as u64;
            pixels[..4].fill(frame as u8);
            let address = pixels.as_ptr() as u64;
            if !filming.show(address, length, width * 4, width, height, 0) {
                break;
            }
            filming.play(tone::frame(frame, 900.0, 0.3).to_vec());
            std::thread::sleep(FRAME);
        }
    });
    bob.until("an offer", |it| !it.shares.is_empty()).await;
    let share = bob.phone.screen().shares.remove(0);
    assert_eq!(share.title, "Ann shares a screen");
    assert_eq!((share.is_camera, share.watching), (false, Watching::Not));
    let ShareId::Other { number } = share.id else {
        panic!("{share:?}");
    };
    sleep(Duration::from_millis(500)).await;
    assert!(bob.phone.picture(share.id).is_none(), "nobody asked for it");

    bob.phone.watch(number);
    let is_green = |user: &User, id, (width, height): (u32, u32)| {
        let Some(still) = user.phone.picture(id) else {
            return false;
        };
        assert_eq!((still.width(), still.height()), (width, height));
        assert_eq!(still.length(), u64::from(width * height * 4));
        let pixels = still.address() as *const [u8; 4];
        // SAFETY: That is in the middle of a picture that still exists.
        let [first, green, last, _] =
            unsafe { *pixels.add((width * height / 2 + width / 2) as usize) };
        green > 170 && first < 70 && last < 70
    };
    bob.until("a green picture", |_| is_green(&bob, share.id, (640, 360)))
        .await;
    let own = ShareId::Own { place: 0 };
    ann.until("a preview", |_| is_green(&ann, own, (160, 90)))
        .await;
    ann.until("who watches", |it| it.shares[0].audience == "Bob watches")
        .await;
    bob.hears(900.0).await;

    bob.phone.stop_watching(number);
    ann.until("nobody", |it| it.shares[0].audience == "Nobody watches yet")
        .await;
    assert!(!camera.0.load(Ordering::Relaxed));
    ann.phone.stop_share(0);
    bob.until("the end", |it| it.shares.is_empty()).await;
    ann.until("the end", |it| {
        it.shares.is_empty() && camera.0.load(Ordering::Relaxed)
    })
    .await;
    assert!(ann.phone.picture(own).is_none());

    // The system can end one, too.
    let camera = Arc::new(Camera(AtomicBool::new(false)));
    let film = ann.phone.share(true, false, Arc::clone(&camera) as _);
    bob.until("a camera", |it| it.shares.iter().any(|it| it.is_camera))
        .await;
    film.end();
    bob.until("its end", |it| it.shares.is_empty()).await;
    ann.until("its end", |_| camera.0.load(Ordering::Relaxed))
        .await;
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn rejects_malformed_device_keys() {
    for length in [0, 31, 32, 33, 63, 65] {
        let result = Phone::new(
            ".".into(),
            vec![1; length],
            Arc::new(Devices::default()),
            None,
            Arc::new(Bell::default()),
        );
        assert!(result.is_err());
    }
}
