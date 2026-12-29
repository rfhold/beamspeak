//! Calls that ring, files and sharing.

use std::path::PathBuf;

use beamspeak_protocol::{CallState, FILE_PIECE_BYTES, ShareKind, ShareSize, sealed_file_bytes};
use beamspeak_server::{Allowed, Permissions};

use super::*;

/// Gone at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("beamspeak-{}", uuid::Uuid::new_v4())))
    }

    fn count(&self) -> usize {
        std::fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ring(scope: &str) -> Body {
    let scope = scope.into();
    Body::CallRing(pb::CallRing { scope })
}

fn stop_voice() -> Body {
    let stream_id = "main".into();
    Body::VoiceStop(pb::VoiceStop { stream_id })
}

fn mute(scope: &str, muted: bool) -> Body {
    let scope = scope.into();
    Body::Mute(pb::Mute { scope, muted })
}

fn id(number: u8) -> Vec<u8> {
    vec![number; 16]
}

fn attachment(number: u8, size: u64) -> pb::Attachment {
    pb::Attachment {
        content: Some(pb::File {
            id: id(number).into(),
            key: vec![9; 32].into(),
            size,
        }),
        name: "notes.txt".into(),
        media_type: "text/plain".into(),
        ..Default::default()
    }
}

fn with_files(scope: &str, files: Vec<pb::Attachment>) -> Body {
    Body::TextPublish(pb::TextPublish {
        scope: scope.into(),
        text: String::new(),
        files,
    })
}

/// As if encrypted, for a file of this size.
fn content(size: u64) -> Vec<u8> {
    (0..sealed_file_bytes(size)).map(|it| it as u8).collect()
}

impl Client {
    async fn call(&mut self) -> pb::CallEvent {
        self.until(|body| match body {
            Body::CallEvent(event) => Some(event),
            _ => None,
        })
        .await
    }

    async fn allowances(&mut self) -> pb::Allowances {
        self.until(|body| match body {
            Body::Allowances(it) => Some(it),
            _ => None,
        })
        .await
    }

    async fn mute_list(&mut self) -> Vec<String> {
        self.until(|body| match body {
            Body::MuteList(it) => Some(it.scopes),
            _ => None,
        })
        .await
    }

    async fn share(&mut self) -> pb::ShareEvent {
        self.until(|body| match body {
            Body::ShareEvent(it) => Some(it),
            _ => None,
        })
        .await
    }

    async fn watchers(&mut self) -> pb::ShareWatchers {
        self.until(|body| match body {
            Body::ShareWatchers(it) => Some(it),
            _ => None,
        })
        .await
    }

    /// Returns how much the server has, or why it does not want the file.
    async fn start_file(&mut self, scope: &str, number: u8, size: u64) -> Result<u64, String> {
        let start = pb::FileStart {
            scope: scope.into(),
            id: id(number).into(),
            size: sealed_file_bytes(size),
        };
        self.send(Body::FileStart(start)).await;
        let state = self.until(|body| match body {
            Body::FileState(state) => Some(Ok(state.received)),
            Body::Error(error) => Some(Err(error.code)),
            _ => None,
        });
        let received = state.await?;
        self.until(|body| matches!(body, Body::Ack(_)).then_some(()))
            .await;
        Ok(received)
    }

    async fn send_piece(&mut self, number: u8, offset: usize, data: &[u8]) -> Result<(), String> {
        let piece = pb::FileData {
            id: id(number).into(),
            offset: offset as u64,
            data: data.to_vec().into(),
        };
        self.request(Body::FileData(piece)).await
    }

    async fn upload(&mut self, scope: &str, number: u8, size: u64) {
        assert_eq!(self.start_file(scope, number, size).await, Ok(0));
        let mut offset = 0;
        for piece in content(size).chunks(FILE_PIECE_BYTES) {
            self.send_piece(number, offset, piece).await.unwrap();
            offset += piece.len();
        }
    }

    async fn download(&mut self, scope: &str, id: Vec<u8>, size: u64) -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        while all.len() < sealed_file_bytes(size) as usize {
            let request = pb::FileRequest {
                scope: scope.into(),
                id: id.clone().into(),
                offset: all.len() as u64,
            };
            self.send(Body::FileRequest(request)).await;
            let piece = self.until(|body| match body {
                Body::FileData(piece) => Some(Ok(piece)),
                Body::Error(error) => Some(Err(error.code)),
                _ => None,
            });
            let piece = piece.await?;
            assert_eq!((&piece.id[..], piece.offset), (&id[..], all.len() as u64));
            all.extend_from_slice(&piece.data);
        }
        Ok(all)
    }
}

#[tokio::test]
async fn a_call_rings_until_it_is_answered_declined_or_given_up() {
    let issuer = Issuer::from_seed([5; 32]);
    let url = start(with_agents(&issuer, Store::memory().unwrap())).await;
    let mut ann = Person::arrive(&issuer, &url, 1, "Ann").await;
    let mut bob = Person::arrive(&issuer, &url, 2, "Bob").await;
    let mut phone = Person::arrive(&issuer, &url, 2, "Bob").await;
    let both = consent(&issuer, &url, &[1, 2]);
    let scope = ann.writes_to(&["Bob"], both).await;
    let voice = || publish_voice(&scope, "main");
    let refused = ann.client.request(ring("lobby")).await;
    assert_eq!(refused.unwrap_err(), "not_allowed");
    let refused = ann.client.request(ring(&scope)).await;
    assert_eq!(refused.unwrap_err(), "not_in_voice");

    // Answering on one device ends it on the others.
    ann.client.request(voice()).await.unwrap();
    ann.client.request(ring(&scope)).await.unwrap();
    for device in [&mut bob, &mut phone] {
        let call = device.client.call().await;
        assert_eq!(
            (&call.scope, call.state()),
            (&scope, CallState::Unspecified)
        );
        assert_eq!(call.from.unwrap().handle, "Ann");
    }
    bob.client.request(subscribe(&scope)).await.unwrap();
    bob.client.request(voice()).await.unwrap();
    assert_eq!(phone.client.call().await.state(), CallState::Answered);
    let refused = ann.client.request(ring(&scope)).await;
    assert_eq!(refused.unwrap_err(), "nobody_to_call");

    // Whoever comes later learns of it, and may decline.
    bob.client.request(stop_voice()).await.unwrap();
    ann.client.request(ring(&scope)).await.unwrap();
    assert_eq!(phone.client.call().await.state(), CallState::Unspecified);
    let mut late = Person::arrive(&issuer, &url, 2, "Bob").await;
    late.client
        .send(Body::DirectsRequest(pb::DirectsRequest {}))
        .await;
    assert_eq!(late.client.call().await.state(), CallState::Unspecified);
    let decline = pb::CallDecline {
        scope: scope.clone(),
    };
    late.client.send(Body::CallDecline(decline)).await;
    assert_eq!(phone.client.call().await.state(), CallState::Declined);
    let declined = ann.client.call().await;
    assert_eq!(declined.state(), CallState::Declined);
    assert_eq!(declined.declined_by, "Bob");
    assert!(ann.history(&scope).await.is_empty(), "nothing was missed");

    // Giving up leaves a record.
    ann.client.request(ring(&scope)).await.unwrap();
    assert_eq!(phone.client.call().await.state(), CallState::Unspecified);
    ann.client.send(stop_voice()).await;
    assert_eq!(phone.client.call().await.state(), CallState::Cancelled);
    let missed = bob.hears().await;
    assert!(missed.missed_call && missed.text.is_empty() && missed.number > 0);
    assert_eq!(missed.handle, "Ann");
    assert_eq!(bob.history(&scope).await, [missed]);

    // Whoever ends the contact is not called any longer.
    let mut ann = Person::arrive(&issuer, &url, 1, "Ann").await;
    ann.client.request(subscribe(&scope)).await.unwrap();
    ann.client.request(voice()).await.unwrap();
    ann.client.request(ring(&scope)).await.unwrap();
    assert_eq!(phone.client.call().await.state(), CallState::Unspecified);
    let user = ann.user.to_vec().into();
    let end = Body::ContactEnd(pb::ContactEnd { user });
    phone.client.send(end).await;
    assert_eq!(phone.client.call().await.state(), CallState::Cancelled);
    let refused = ann.client.request(ring(&scope)).await;
    assert_eq!(refused.unwrap_err(), "contact_required");
    assert_eq!(bob.history(&scope).await.len(), 1);
}

#[tokio::test]
async fn a_call_in_a_group_ends_for_each_person() {
    let issuer = Issuer::from_seed([5; 32]);
    let url = start(Config {
        ring: Some(Duration::from_secs(1)),
        ..with_agents(&issuer, Store::memory().unwrap())
    })
    .await;
    let mut ann = Person::arrive(&issuer, &url, 1, "Ann").await;
    let mut bob = Person::arrive(&issuer, &url, 2, "Bob").await;
    let mut eve = Person::arrive(&issuer, &url, 3, "Eve").await;
    let all = consent(&issuer, &url, &[1, 2, 3]);
    let scope = ann.writes_to(&["Bob", "Eve"], all).await;
    let voice = publish_voice(&scope, "main");
    ann.client.request(voice).await.unwrap();
    ann.client.request(ring(&scope)).await.unwrap();
    let rings = bob.client.call().await;
    assert_eq!(eve.client.call().await, rings);
    let decline = pb::CallDecline {
        scope: scope.clone(),
    };
    bob.client.send(Body::CallDecline(decline)).await;
    assert_eq!(bob.client.call().await.state(), CallState::Declined);
    assert_eq!(ann.client.call().await.declined_by, "Bob");
    assert_eq!(eve.client.call().await.state(), CallState::Missed);
    assert_eq!(ann.client.call().await.state(), CallState::Missed);
    assert!(ann.hears().await.missed_call);
}

#[tokio::test]
async fn muting_reaches_all_devices_and_lasts() {
    let issuer = Issuer::from_seed([5; 32]);
    let url = start(with_agents(&issuer, Store::memory().unwrap())).await;
    let mut bob = Person::arrive(&issuer, &url, 2, "Bob").await;
    let mut phone = Person::arrive(&issuer, &url, 2, "Bob").await;
    bob.client.request(mute("lobby", true)).await.unwrap();
    assert_eq!(phone.client.mute_list().await, ["lobby"]);
    let foreign = mute("direct/0123456789abcdef", true);
    bob.client.request(foreign).await.unwrap_err();
    let entered = Person::enter(&issuer, &url, (2, "Bob"), "", false).await;
    let (mut later, _) = entered.unwrap();
    assert_eq!(later.client.mute_list().await, ["lobby"]);
    later.client.request(mute("lobby", false)).await.unwrap();
    assert!(phone.client.mute_list().await.is_empty());
}

#[tokio::test]
async fn owners_decide_who_shares_and_sends_files() {
    let issuer = Issuer::from_seed([5; 32]);
    let (folder, store) = (Folder::new(), Store::memory().unwrap());
    let config = || Config {
        owners: [[1; 32]].into(),
        relay: Some(relay()),
        video: Some(([127, 0, 0, 1], 0).into()),
        files: Some(folder.0.clone()),
        ..with_agents(&issuer, store.clone())
    };
    let url = start(config()).await;
    let mut olga = Person::arrive(&issuer, &url, 1, "Olga").await;
    let mut ann = Person::arrive(&issuer, &url, 2, "Ann").await;
    let refused = Body::ServerRulesRequest(pb::ServerRulesRequest {});
    let refused = ann.client.request(refused).await;
    assert_eq!(refused.unwrap_err(), "not_allowed");
    let rules = |sharing: pb::Allowed, files: pb::Allowed, file_space| {
        Body::ServerRules(pb::ServerRules {
            sharing: sharing.into(),
            files: files.into(),
            file_space,
            file_space_used: 0,
        })
    };
    let (nobody, members) = (pb::Allowed::Nobody, pb::Allowed::Members);
    let refused = ann.client.request(rules(members, members, 0)).await;
    assert_eq!(refused.unwrap_err(), "not_allowed");

    let voice = publish_voice("lobby", "main");
    ann.client.request(voice).await.unwrap();
    ann.client.request(screen("lobby", "a", 0)).await.unwrap();
    olga.client
        .request(rules(nobody, members, 100_000))
        .await
        .unwrap();
    let allowed = ann.client.allowances().await;
    assert!(!allowed.share && allowed.send_files);
    assert!(!ann.client.share().await.active);
    let refused = ann.client.request(screen("lobby", "a", 0)).await;
    assert_eq!(refused.unwrap_err(), "not_allowed");
    let refused = ann.client.start_file("lobby", 1, 100_000).await;
    assert_eq!(refused.unwrap_err(), "no_space");
    ann.client.upload("lobby", 1, 500).await;
    let refused = ann.client.start_file("lobby", 2, 500).await;
    assert_eq!(
        refused.unwrap_err(),
        "no_space",
        "tiny files count for more"
    );
    olga.client
        .send(Body::ServerRulesRequest(pb::ServerRulesRequest {}))
        .await;
    let now = olga.client.until(|body| match body {
        Body::ServerRules(rules) => Some(rules),
        _ => None,
    });
    let now = now.await;
    assert_eq!((now.sharing(), now.files()), (nobody, members));
    assert_eq!((now.file_space, now.file_space_used), (100_000, 65_536));

    // What an owner decided holds against how the server is started.
    let url = start(Config {
        rules: Permissions {
            sharing: Allowed::Everyone,
            files: Allowed::Nobody,
            ..Default::default()
        },
        ..config()
    })
    .await;
    let entered = Person::enter(&issuer, &url, (2, "Ann"), "", false).await;
    let allowed = entered.unwrap().0.client.allowances().await;
    assert!(!allowed.share && allowed.send_files);
}

#[tokio::test]
async fn files_come_with_their_message_and_go_with_it() {
    const SIZE: u64 = 100_000;
    let issuer = Issuer::from_seed([5; 32]);
    let (folder, store) = (Folder::new(), Store::memory().unwrap());
    let config = || Config {
        owners: [[1; 32]].into(),
        files: Some(folder.0.clone()),
        ..with_agents(&issuer, store.clone())
    };
    let url = start(config()).await;
    let mut ann = Person::arrive(&issuer, &url, 1, "Ann").await;
    let mut bob = Person::arrive(&issuer, &url, 2, "Bob").await;
    ann.client.request(keep_in("lobby")).await.unwrap();

    // An upload goes on after the connection was lost.
    let data = content(SIZE);
    let (first, second) = data.split_at(FILE_PIECE_BYTES);
    assert_eq!(ann.client.start_file("lobby", 1, SIZE).await, Ok(0));
    ann.client.send_piece(1, 0, first).await.unwrap();
    drop(ann);
    let mut ann = Person::arrive(&issuer, &url, 1, "Ann").await;
    let file = || with_files("lobby", vec![attachment(1, SIZE)]);
    let refused = ann.client.request(file()).await;
    assert_eq!(refused.unwrap_err(), "incomplete_file");
    let there = ann.client.start_file("lobby", 1, SIZE).await;
    assert_eq!(there, Ok(first.len() as u64));
    ann.client.send_piece(1, first.len(), second).await.unwrap();

    // Nobody else can have it before it is sent, or send it.
    let early = bob.client.download("lobby", id(1), SIZE).await;
    assert_eq!(early.unwrap_err(), "unknown_file");
    let refused = bob.client.request(file()).await;
    assert_eq!(refused.unwrap_err(), "unknown_file");
    let wrong = with_files("lobby", vec![attachment(1, SIZE + 1)]);
    let refused = ann.client.request(wrong).await;
    assert_eq!(refused.unwrap_err(), "incomplete_file");
    ann.client.request(file()).await.unwrap();
    let said = bob.hears().await;
    assert_eq!(said.files, [attachment(1, SIZE)]);
    let got = bob.client.download("lobby", id(1), SIZE).await;
    assert!(got.unwrap() == data);
    let elsewhere = bob.client.download("hall", id(1), SIZE).await;
    assert_eq!(elsewhere.unwrap_err(), "unknown_file");
    let again = ann.client.request(file()).await;
    assert_eq!(again.unwrap_err(), "unknown_file");

    // Erasing the message deletes it at once.
    let erase = pb::TextErase {
        scope: "lobby".into(),
        number: said.number,
    };
    ann.client.request(Body::TextErase(erase)).await.unwrap();
    let gone = bob.hears().await;
    assert!(gone.erased && gone.files.is_empty());
    assert_eq!(folder.count(), 0);
    let refused = bob.client.download("lobby", id(1), SIZE).await;
    assert_eq!(refused.unwrap_err(), "unknown_file");

    // Without a history, those who are there can still have it.
    ann.client.request(subscribe("hall")).await.unwrap();
    bob.client.request(subscribe("hall")).await.unwrap();
    ann.client.upload("hall", 2, 10).await;
    let brief = with_files("hall", vec![attachment(2, 10)]);
    ann.client.request(brief).await.unwrap();
    assert_eq!(bob.hears().await.number, 0);
    let got = bob.client.download("hall", id(2), 10).await;
    assert!(got.unwrap() == content(10));

    // When a channel stops to keep messages, their files go as well.
    ann.client.upload("lobby", 3, 10).await;
    let kept = with_files("lobby", vec![attachment(3, 10)]);
    ann.client.request(kept).await.unwrap();
    let forget = Body::KeepPublish(pb::KeepPublish {
        scope: "lobby".into(),
        ..Default::default()
    });
    ann.client.request(forget).await.unwrap();
    let refused = bob.client.download("lobby", id(3), 10).await;
    assert_eq!(refused.unwrap_err(), "unknown_file");
    assert_eq!(folder.count(), 2);
    drop((ann, bob));
    start(config()).await;
    for _ in 0..100 {
        if folder.count() == 1 {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(folder.count(), 1, "only the recent one is left");
}

#[tokio::test]
async fn reports_have_files_of_their_own() {
    let issuer = Issuer::from_seed([5; 32]);
    let folder = Folder::new();
    let url = start(Config {
        owners: [[1; 32]].into(),
        files: Some(folder.0.clone()),
        ..with_agents(&issuer, Store::memory().unwrap())
    })
    .await;
    let mut olga = Person::arrive(&issuer, &url, 1, "Olga").await;
    let mut ann = Person::arrive(&issuer, &url, 2, "Ann").await;
    let mut bob = Person::arrive(&issuer, &url, 3, "Bob").await;
    let both = consent(&issuer, &url, &[2, 3]);
    let scope = bob.writes_to(&["Ann"], both).await;
    ann.client.request(subscribe(&scope)).await.unwrap();
    bob.client.upload(&scope, 1, 10).await;
    let message = pb::SealedText {
        files: vec![id(1).into()],
        format: 1,
        ..sealed(&scope, &[])
    };
    bob.client.request(Body::SealedText(message)).await.unwrap();
    let said = ann.hears().await;
    let got = ann.client.download(&scope, id(1), 10).await;
    assert!(got.unwrap() == content(10));
    let foreign = olga.client.download(&scope, id(1), 10).await;
    foreign.unwrap_err();

    let report = |files| {
        Body::Report(pb::Report {
            scope: scope.clone(),
            number: said.number,
            text: "look at this".into(),
            files,
            ..Default::default()
        })
    };
    let refused = ann.client.request(report(vec![attachment(2, 10)])).await;
    assert_eq!(refused.unwrap_err(), "invalid_file");
    let shown = report(vec![attachment(1, 10)]);
    ann.client.request(shown).await.unwrap();
    let told = olga.client.until(|body| match body {
        Body::TextEvent(event) if event.scope.starts_with("direct/") => Some(event),
        _ => None,
    });
    let told = told.await;
    let copy = told.files[0].content.clone().unwrap();
    assert_ne!(copy.id, id(1));
    let copy = copy.id.to_vec();
    let erase = pb::TextErase {
        scope: scope.clone(),
        number: said.number,
    };
    bob.client.request(Body::TextErase(erase)).await.unwrap();
    let gone = ann.client.download(&scope, id(1), 10).await;
    assert_eq!(gone.unwrap_err(), "unknown_file");
    let got = olga.client.download(&told.scope, copy, 10).await;
    assert!(got.unwrap() == content(10));
}

fn screen(scope: &str, share_id: &str, place: u32) -> Body {
    Body::SharePublish(pb::SharePublish {
        scope: scope.into(),
        share_id: share_id.into(),
        kind: ShareKind::Screen.into(),
        sound: false,
        place,
    })
}

fn watch(video_id: u32, size: ShareSize) -> Body {
    let size = size.into();
    Body::ShareWatch(pb::ShareWatch { video_id, size })
}

#[tokio::test]
async fn people_in_voice_share_and_watch() {
    let url = start(Config {
        relay: Some(relay()),
        video: Some(([127, 0, 0, 1], 0).into()),
        ..Default::default()
    })
    .await;
    let mut ann = Client::join(&url, "room").await;
    let mut bob = Client::join(&url, "room").await;
    let mut eve = Client::join(&url, "room").await;
    let refused = ann.request(screen("room", "a", 0)).await;
    assert_eq!(refused.unwrap_err(), "not_in_voice");
    for client in [&mut ann, &mut bob] {
        client.request(publish_voice("room", "main")).await.unwrap();
    }
    ann.request(screen("room", "a", 0)).await.unwrap();
    let shared = bob.share().await;
    assert!(shared.active && shared.kind() == ShareKind::Screen);
    assert_eq!((&shared.participant_id, &*shared.share_id), (&ann.id, "a"));
    assert!(![0, ann.voice_id, bob.voice_id].contains(&shared.video_id));
    let video = shared.video_id;

    // Keys go only to those who watch, and the sharer knows who does.
    let key = pb::VoiceShare {
        scope: "room".into(),
        participant_id: ann.id.clone(),
        to: bob.id.clone(),
        epoch: 1,
        sealed: vec![4; 96].into(),
        signature: vec![5; 64].into(),
        video_id: video,
    };
    let early = pb::VoiceShare {
        epoch: 2,
        ..key.clone()
    };
    ann.request(Body::VoiceShare(early)).await.unwrap();
    let refused = eve.request(watch(video, ShareSize::Full)).await;
    assert_eq!(refused.unwrap_err(), "not_in_voice");
    let refused = bob.request(watch(video + 100, ShareSize::Full)).await;
    assert_eq!(refused.unwrap_err(), "unknown_share");
    bob.send(watch(video, ShareSize::Full)).await;
    let watching = ann.watchers().await;
    assert_eq!(watching.video_id, video);
    assert_eq!(watching.participant_ids, [bob.id.clone()]);
    ann.request(Body::VoiceShare(key.clone())).await.unwrap();
    let got = bob.until(|body| match body {
        Body::VoiceShare(share) => Some(share),
        _ => None,
    });
    assert_eq!(got.await, key);
    let stop = watch(video, ShareSize::Unspecified);
    bob.request(stop).await.unwrap();
    assert!(ann.watchers().await.participant_ids.is_empty());

    // Newcomers learn of everything, and there is an end to it.
    for (share_id, place) in [("a", 0), ("b", 1)] {
        ann.request(screen("room", share_id, place)).await.unwrap();
    }
    for place in [1, 2] {
        let refused = ann.request(screen("room", "c", place)).await;
        assert_eq!(refused.unwrap_err(), "invalid_place");
    }
    for (share_id, place) in [("c", 0), ("d", 1)] {
        bob.request(screen("room", share_id, place)).await.unwrap();
    }
    eve.request(publish_voice("room", "main")).await.unwrap();
    let refused = eve.request(screen("room", "e", 0)).await;
    assert_eq!(refused.unwrap_err(), "too_many_shares");
    let mut zoe = Client::login(&url, &Identity::generate().unwrap()).await;
    zoe.send(subscribe("room")).await;
    let mut shared = Vec::new();
    for _ in 0..4 {
        shared.push(zoe.share().await.share_id);
    }
    shared.sort();
    assert_eq!(shared, ["a", "b", "c", "d"]);
    let stop = pb::ShareStop {
        share_id: "b".into(),
    };
    ann.request(Body::ShareStop(stop)).await.unwrap();
    let stopped = zoe.share().await;
    assert!(!stopped.active && stopped.share_id == "b");
    ann.request(stop_voice()).await.unwrap();
    let stopped = zoe.share().await;
    assert!(!stopped.active && stopped.share_id == "a");
}

#[tokio::test]
async fn watching_ends_out_of_earshot() {
    let url = start(Config {
        relay: Some(relay()),
        video: Some(([127, 0, 0, 1], 0).into()),
        ..Default::default()
    })
    .await;
    let mut ann = Client::join(&url, "world").await;
    let mut bob = Client::join(&url, "world").await;
    for (client, x) in [(&mut ann, 0.0), (&mut bob, 5.0)] {
        client
            .request(publish_voice("world", "main"))
            .await
            .unwrap();
        client.send(pose(x, 1)).await;
    }
    ann.request(screen("world", "a", 0)).await.unwrap();
    let video = bob.share().await.video_id;
    bob.request(watch(video, ShareSize::Small)).await.unwrap();
    assert_eq!(ann.watchers().await.participant_ids, [bob.id.clone()]);
    bob.send(pose(50.0, 2)).await;
    assert!(ann.watchers().await.participant_ids.is_empty());
    let ended = bob.until(|body| match body {
        Body::ShareWatch(watch) => Some(watch),
        _ => None,
    });
    let ended = ended.await;
    assert_eq!(
        (ended.video_id, ended.size()),
        (video, ShareSize::Unspecified)
    );
    let refused = bob.request(watch(video, ShareSize::Small)).await;
    assert_eq!(refused.unwrap_err(), "unknown_share");
}

#[tokio::test]
async fn guests_get_only_the_files_that_they_may_read() {
    let issuer = Issuer::from_seed([5; 32]);
    let (folder, store) = (Folder::new(), Store::memory().unwrap());
    let members = Members::open(store.clone(), "").await.unwrap();
    let url = start(Config {
        members: Some(Arc::new(members)),
        owners: [[1; 32]].into(),
        files: Some(folder.0.clone()),
        ..with_agents(&issuer, store)
    })
    .await;
    let mut olga = Person::arrive(&issuer, &url, 1, "Olga").await;
    let den = Body::ChannelSet(pb::ChannelSet {
        name: "den".into(),
        private: true,
        ..Default::default()
    });
    olga.client.request(den).await.unwrap();
    olga.client.request(subscribe("den")).await.unwrap();
    olga.client.request(keep_in("den")).await.unwrap();
    let send = async |olga: &mut Person, number| {
        olga.client.upload("den", number, 10).await;
        let message = with_files("den", vec![attachment(number, 10)]);
        olga.client.request(message).await.unwrap();
    };
    send(&mut olga, 1).await;
    let request = pb::InviteCreate {
        people: 1,
        channel: "den".into(),
        history: false,
    };
    olga.client.send(Body::InviteCreate(request)).await;
    let made = olga.client.until(|body| match body {
        Body::Invite(invite) => Some(invite.code),
        _ => None,
    });
    let code = made.await;
    olga.acked().await;
    let entered = Person::enter(&issuer, &url, (2, "Gus"), &code, true).await;
    let (mut guest, list) = entered.unwrap();
    assert!(list.is_guest);
    let allowed = guest.client.allowances().await;
    assert!(!allowed.send_files && allowed.max_file_bytes > 0);
    let refused = guest.client.start_file("den", 9, 10).await;
    assert_eq!(refused.unwrap_err(), "not_allowed");
    send(&mut olga, 2).await;
    let before = guest.client.download("den", id(1), 10).await;
    assert_eq!(before.unwrap_err(), "unknown_file");
    let after = guest.client.download("den", id(2), 10).await;
    assert!(after.unwrap() == content(10));
    let outside = guest.client.download("lobby", id(2), 10).await;
    assert_eq!(outside.unwrap_err(), "not_allowed");
}
