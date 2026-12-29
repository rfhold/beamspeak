use super::*;
use crate::session::LINK_RETRY;
use crate::{Frames, Identity, Status};
use std::time::Instant;

fn channel(id: u32, in_voice: bool) -> (Session, pb::VoiceKey) {
    let mut session = Session::new(Identity::generate().unwrap(), None);
    session.address = "chat.example:443".into();
    session.state.id = format!("p{id}");
    session.voice_id = id;
    session.state.status = Status::Online;
    session.state.channel = "lobby".into();
    session.relayed_voices = 8;
    session.advertise_key();
    let Output::Send(bytes) = session.poll().unwrap() else {
        panic!()
    };
    let Some(Body::VoiceKey(hello)) = pb::Envelope::decode(&bytes[..]).unwrap().body else {
        panic!()
    };
    session.set_voice(in_voice);
    session.outputs.clear();
    (session, hello)
}

fn introduce(session: &mut Session, hello: &pb::VoiceKey, active: bool) {
    session.presence(pb::PresenceEvent {
        participant_id: hello.participant_id.clone(),
        user: hello.device.clone(),
        present: true,
        ..Default::default()
    });
    session.learn_key(hello.clone());
    if active {
        session.voice(pb::VoiceEvent {
            participant_id: hello.participant_id.clone(),
            active: true,
            voice_id: hello.voice_id,
            ..Default::default()
        });
    }
}

fn drain(session: &mut Session, frames: &mut Frames) -> Vec<pb::VoiceShare> {
    let mut shares = vec![];
    while let Some(output) = session.poll() {
        match output {
            Output::Send(bytes) => match pb::Envelope::decode(&bytes[..]).unwrap().body {
                Some(Body::VoiceShare(share)) => shares.push(share),
                Some(Body::VoiceShares(batch)) => shares.extend(batch.shares),
                _ => {}
            },
            Output::Media {
                sender: true,
                voice_id,
                key,
                ..
            } => frames.set_sender(voice_id, key.as_bytes()),
            Output::Media {
                sender: false,
                voice_id,
                key,
                ..
            } => frames.set_receiver(voice_id, key.as_bytes()),
            _ => {}
        }
    }
    shares
}

#[test]
fn voice_rotates_on_joins_departures_and_restarts() {
    let (mut a, alice) = channel(1, true);
    let (mut b, bob) = channel(2, true);
    let (mut c, carol) = channel(3, true);
    let (mut af, mut bf, mut cf) = (Frames::new(), Frames::new(), Frames::new());
    introduce(&mut a, &bob, true);
    introduce(&mut b, &alice, true);
    introduce(&mut c, &alice, true);
    a.tick();
    let first = drain(&mut a, &mut af).pop().unwrap();
    let mut wrong = first.clone();
    wrong.epoch += 1;
    b.receive_share(wrong);
    drain(&mut b, &mut bf);
    let packet = af.encrypt(b"first").unwrap();
    assert!(bf.decrypt(1, &packet).is_none());
    b.receive_share(first.clone());
    drain(&mut b, &mut bf);
    assert_eq!(bf.decrypt(1, &packet).unwrap(), b"first");
    b.receive_share(first.clone());
    assert!(b.poll().is_none());
    assert!(bf.decrypt(1, &packet).is_none());

    introduce(&mut a, &carol, true);
    a.tick();
    let shares = drain(&mut a, &mut af);
    assert_eq!(shares.len(), 2);
    for share in shares {
        b.receive_share(share.clone());
        c.receive_share(share);
    }
    drain(&mut b, &mut bf);
    drain(&mut c, &mut cf);
    assert!(cf.decrypt(1, &packet).is_none());
    let playing = af.encrypt(b"still here").unwrap();
    assert_eq!(bf.decrypt(1, &playing).unwrap(), b"still here");
    assert!(cf.decrypt(1, &playing).is_none());
    a.tick();
    drain(&mut a, &mut af);
    let both = af.encrypt(b"hi").unwrap();
    assert_eq!(cf.decrypt(1, &both).unwrap(), b"hi");
    assert_eq!(bf.decrypt(1, &both).unwrap(), b"hi");

    a.presence(pb::PresenceEvent {
        participant_id: "p2".into(),
        ..Default::default()
    });
    drain(&mut a, &mut af);
    assert!(af.encrypt(b"wait").is_none());
    a.tick();
    let shares = drain(&mut a, &mut af);
    assert_eq!(shares.len(), 1);
    c.receive_share(shares[0].clone());
    drain(&mut c, &mut cf);
    let after = af.encrypt(b"after").unwrap();
    assert_eq!(cf.decrypt(1, &after).unwrap(), b"after");
    assert!(bf.decrypt(1, &after).is_none());
    a.open_relay();
    a.tick();
    let mut replacement = Frames::new();
    let shares = drain(&mut a, &mut replacement);
    let packet = replacement.encrypt(b"again").unwrap();
    assert!(cf.decrypt(1, &packet).is_none());
    c.receive_share(shares[0].clone());
    drain(&mut c, &mut cf);
    assert_eq!(cf.decrypt(1, &packet).unwrap(), b"again");
    a.join("another");
    drain(&mut a, &mut replacement);
    assert!(replacement.encrypt(b"not there").is_none());
}

#[test]
fn leaving_voice_revokes_the_previous_streams() {
    let (mut a, alice) = channel(1, true);
    let (mut b, bob) = channel(2, true);
    introduce(&mut a, &bob, true);
    introduce(&mut b, &alice, true);
    let mut af = Frames::new();
    let mut bf = Frames::new();
    a.tick();
    b.tick();
    b.receive_share(drain(&mut a, &mut af).pop().unwrap());
    a.receive_share(drain(&mut b, &mut bf).pop().unwrap());
    drain(&mut a, &mut af);
    let before = bf.encrypt(b"old").unwrap();
    assert!(a.room.peers["p2"].audio.is_some());
    a.set_voice(false);
    drain(&mut a, &mut af);
    assert!(af.encrypt(b"gone").is_none());
    assert!(a.room.peers["p2"].audio.is_none());
    a.set_voice(true);
    a.tick();
    let mut again = Frames::new();
    drain(&mut a, &mut again);
    assert!(again.decrypt(2, &before).is_none());
    a.voice(pb::VoiceEvent {
        participant_id: "p2".into(),
        active: true,
        voice_id: 3,
        ..Default::default()
    });
    a.tick();
    assert!(drain(&mut a, &mut again).is_empty());
    assert!(again.encrypt(b"wait for new key").is_none());
}

#[test]
fn reading_captions_does_not_grant_audio() {
    let (mut a, alice) = channel(1, true);
    let (mut b, bob) = channel(2, false);
    let (_, carol) = channel(3, true);
    let mut unverified = bob.clone();
    unverified.key = vec![7; 32].into();
    introduce(&mut a, &unverified, true);
    assert!(a.room.peers.is_empty());
    introduce(&mut a, &bob, false);
    a.voice(pb::VoiceEvent {
        participant_id: "p2".into(),
        active: false,
        ..Default::default()
    });
    introduce(&mut a, &carol, true);
    introduce(&mut b, &alice, true);
    a.set_captions(true);
    a.tick();
    let shares = drain(&mut a, &mut Frames::new());
    assert_eq!(shares.len(), 2);
    for share in shares {
        b.receive_share(share);
    }
    assert!(b.room.peers["p1"].audio.is_none());
    assert!(b.room.peers["p1"].captions.is_some());
    a.utter(7, "spoken locally", true);
    let Output::Send(bytes) = a.poll().unwrap() else {
        panic!()
    };
    let Some(Body::UtterancePublish(update)) = pb::Envelope::decode(&bytes[..]).unwrap().body
    else {
        panic!()
    };
    assert!(update.text.is_empty());
    let mut event = pb::UtteranceEvent {
        scope: "lobby".into(),
        participant_id: "p1".into(),
        spoken: true,
        utterance_id: 8,
        caption: update.caption,
        ..Default::default()
    };
    assert_eq!(b.decrypt_caption(&event), None);
    event.utterance_id = 7;
    assert_eq!(b.decrypt_caption(&event).unwrap(), "spoken locally");
    assert_eq!(b.decrypt_caption(&event), None);
}

#[test]
#[ignore = "local release benchmark"]
fn crowd_key_cost() {
    let (mut sender, hello) = channel(1, true);
    let mut listeners = BTreeMap::new();
    for i in 2..=200 {
        let (mut peer, key) = channel(i, true);
        introduce(&mut peer, &hello, true);
        listeners.insert(key.participant_id.clone(), (peer, key));
    }
    let t = Instant::now();
    for (_, key) in listeners.values() {
        introduce(&mut sender, key, true);
    }
    let setup = t.elapsed();
    let mut ticks = vec![];
    let mut receipt = vec![];
    let mut frames = Frames::new();
    let mut bytes = 0;
    loop {
        let t = Instant::now();
        sender.tick();
        let shares = drain(&mut sender, &mut frames);
        ticks.push(t.elapsed());
        assert!(shares.len() <= 3 * pb::SHARE_BATCH);
        for share in shares {
            bytes += share.encoded_len();
            let listener = &mut listeners.get_mut(&share.to).unwrap().0;
            let t = Instant::now();
            listener.receive_share(share);
            receipt.push(t.elapsed());
        }
        if sender.room.pending.is_empty() {
            break;
        }
    }
    let packet = frames.encrypt(b"voice").unwrap();
    for (listener, _) in listeners.values_mut() {
        let mut frames = Frames::new();
        drain(listener, &mut frames);
        assert_eq!(frames.decrypt(1, &packet).unwrap(), b"voice");
    }
    receipt.sort();
    assert_eq!(receipt.len(), 199);
    println!(
        "199 listeners, introductions {setup:?}, {bytes} bytes of shares, {} ticks, max tick {:?}, receive p99 {:?}",
        ticks.len(),
        ticks.iter().max().unwrap(),
        receipt[197]
    );
    continuous_audio(200);
}

#[test]
fn established_listeners_keep_playing_through_a_batched_join() {
    continuous_audio(2 * pb::SHARE_BATCH as u32 + 3);
}

// Encode every 20 ms, advance signaling every 50 ms and allow a tick for
// each batch to arrive. The departing listener retains all its old keys.
fn continuous_audio(count: u32) {
    let (mut sender, hello) = channel(1, true);
    let mut listeners = BTreeMap::new();
    let mut output = Frames::new();
    for id in 2..=count {
        let (mut session, key) = channel(id, true);
        introduce(&mut session, &hello, true);
        if id < count {
            introduce(&mut sender, &key, true);
        }
        listeners.insert(key.participant_id.clone(), (session, key, Frames::new()));
    }
    let joiner = format!("p{count}");
    let deliver = |listeners: &mut BTreeMap<String, (Session, pb::VoiceKey, Frames)>,
                   shares: Vec<pb::VoiceShare>| {
        for share in shares {
            let (session, _, frames) = listeners.get_mut(&share.to).unwrap();
            session.receive_share(share);
            drain(session, frames);
        }
    };
    loop {
        sender.tick();
        deliver(&mut listeners, drain(&mut sender, &mut output));
        if sender.room.pending.is_empty() {
            break;
        }
    }
    let mut in_flight = vec![];
    let mut played = 0;
    let mut missed_on_leave = 0;
    let mut joined_at = None;
    let mut longest = std::time::Duration::ZERO;
    for ms in (0..2200).step_by(10) {
        if ms == 100 {
            introduce(&mut sender, &listeners[&joiner].1, true);
        } else if ms == 1200 {
            sender.presence(pb::PresenceEvent {
                participant_id: "p2".into(),
                ..Default::default()
            });
            drain(&mut sender, &mut output);
        }
        if ms % 50 == 0 {
            deliver(&mut listeners, std::mem::take(&mut in_flight));
            let start = Instant::now();
            sender.tick();
            in_flight = drain(&mut sender, &mut output);
            longest = longest.max(start.elapsed());
        }
        if ms % 20 != 0 {
            continue;
        }
        let packet = output.encrypt(&[7; 100]);
        if ms < 1200 {
            assert!(packet.is_some());
        }
        for (id, (_, _, frames)) in &mut listeners {
            let heard = packet.as_ref().and_then(|data| frames.decrypt(1, data));
            if ms >= 1200 && id == "p2" {
                assert!(heard.is_none());
                continue;
            }
            if id == &joiner && joined_at.is_none() {
                if heard.is_none() {
                    continue;
                }
                assert!(ms >= 100);
                joined_at = Some(ms);
            }
            if !(1200..1500).contains(&ms) {
                assert_eq!(heard.as_deref(), Some(&[7; 100][..]), "{id} at {ms}");
                played += 1;
            } else if id == "p3" && heard.is_none() {
                missed_on_leave += 1;
            }
        }
    }
    assert!(joined_at.unwrap() < 1200);
    assert!(missed_on_leave <= 13);
    println!(
        "{count} participants, {played} continuous frames verified, join delay {} ms, departure gap {} ms, longest signaling tick {longest:?}",
        joined_at.unwrap() - 100,
        missed_on_leave * 20
    );
}

/// Lets each see what the other says about shares, as the server would.
fn news(session: &mut Session, body: Body) {
    session.received(&pb::Envelope::new(0, body).encode_to_vec());
}

fn share_event(sharer: &str, id: &str, number: u32, active: bool) -> Body {
    Body::ShareEvent(pb::ShareEvent {
        scope: "lobby".into(),
        participant_id: sharer.into(),
        share_id: id.into(),
        active,
        kind: pb::ShareKind::Screen.into(),
        sound: false,
        video_id: number,
    })
}

fn watchers(number: u32, ids: &[&str]) -> Body {
    Body::ShareWatchers(pb::ShareWatchers {
        video_id: number,
        participant_ids: ids.iter().map(|it| it.to_string()).collect(),
    })
}

/// What a session wants done about shares.
#[derive(Default)]
struct Wants {
    bodies: Vec<Body>,
    opened: Vec<u64>,
    closed: Vec<u64>,
}

fn follow(session: &mut Session, frames: &mut Frames) -> Wants {
    let mut wants = Wants::default();
    while let Some(output) = session.poll() {
        match output {
            Output::Send(bytes) => {
                wants
                    .bodies
                    .extend(pb::Envelope::decode(&bytes[..]).unwrap().body);
            }
            Output::Open {
                link,
                call: crate::Call::Shares,
            } => wants.opened.push(link),
            Output::Close { link } => wants.closed.push(link),
            Output::Video {
                place, number, key, ..
            } => match place {
                Some(_) => frames.set_sender(number, key.as_bytes()),
                None => frames.set_receiver(number, key.as_bytes()),
            },
            _ => {}
        }
    }
    wants
}

fn secrets(wants: &Wants) -> Vec<pb::VoiceShare> {
    let mut shares = Vec::new();
    for body in &wants.bodies {
        match body {
            Body::VoiceShare(it) => shares.push(it.clone()),
            Body::VoiceShares(it) => shares.extend(it.shares.clone()),
            _ => {}
        }
    }
    shares.retain(|it| it.video_id != 0);
    shares
}

/// Ticks until nothing is left to hand out.
fn settle(session: &mut Session, frames: &mut Frames) -> Vec<pb::VoiceShare> {
    let mut all = Vec::new();
    for _ in 0..4 {
        session.tick();
        all.extend(secrets(&follow(session, frames)));
    }
    all
}

/// Ann, who shares her screen as number 9, and two others in voice.
fn sharing() -> ([Session; 3], [Frames; 3], String) {
    let mut people = [channel(1, true), channel(2, true), channel(3, true)];
    let hellos = people.each_ref().map(|it| it.1.clone());
    for (index, (session, _)) in people.iter_mut().enumerate() {
        for (other, hello) in hellos.iter().enumerate() {
            if other != index {
                introduce(session, hello, true);
            }
        }
        session.state.can_share = true;
    }
    let mut sessions = people.map(|it| it.0);
    let mut frames = [Frames::new(), Frames::new(), Frames::new()];
    let place = sessions[0].share(crate::ShareKind::Screen, false);
    assert_eq!(place, Some(0));
    let wants = follow(&mut sessions[0], &mut frames[0]);
    assert_eq!(wants.opened.len(), 1);
    let published = wants.bodies.iter().find_map(|it| match it {
        Body::SharePublish(it) => Some(it.share_id.clone()),
        _ => None,
    });
    let id = published.unwrap();
    for session in &mut sessions {
        news(session, share_event("p1", &id, 9, true));
    }
    (sessions, frames, id)
}

#[test]
fn only_watchers_get_the_secret_of_a_share() {
    let ([mut a, mut b, mut c], [mut af, mut bf, mut cf], _) = sharing();
    assert!(settle(&mut a, &mut af).is_empty());
    assert!(af.encrypt(b"nobody watches").is_none());

    b.watch(9, Some(crate::ShareSize::Full));
    let wants = follow(&mut b, &mut bf);
    assert_eq!(wants.opened.len(), 1);
    assert!(wants.bodies.iter().any(|it| matches!(it,
        Body::ShareWatch(it) if it.video_id == 9 && it.size() == pb::ShareSize::Full)));
    news(&mut a, watchers(9, &["p2"]));
    let shares = settle(&mut a, &mut af);
    assert_eq!(shares.iter().map(|it| &*it.to).collect::<Vec<_>>(), ["p2"]);
    let frame = af.encrypt(b"picture").unwrap();

    // The server can neither use it for voice nor for another share.
    for number in [0, 8] {
        let mut wrong = shares[0].clone();
        wrong.video_id = number;
        b.receive_share(wrong);
    }
    c.receive_share(shares[0].clone());
    follow(&mut b, &mut bf);
    follow(&mut c, &mut cf);
    assert!(bf.decrypt(9, &frame).is_none());
    assert!(cf.decrypt(9, &frame).is_none());
    b.receive_share(shares[0].clone());
    follow(&mut b, &mut bf);
    assert_eq!(bf.decrypt(9, &frame).unwrap(), b"picture");

    // Whoever comes later cannot see what was before.
    c.watch(9, Some(crate::ShareSize::Small));
    follow(&mut c, &mut cf);
    news(&mut a, watchers(9, &["p2", "p3"]));
    let between = af.encrypt(b"goes on").unwrap();
    let later = settle(&mut a, &mut af);
    assert_eq!(later.len(), 2);
    for share in &later {
        b.receive_share(share.clone());
        c.receive_share(share.clone());
    }
    follow(&mut b, &mut bf);
    follow(&mut c, &mut cf);
    let both = af.encrypt(b"both").unwrap();
    assert_eq!(bf.decrypt(9, &between).unwrap(), b"goes on");
    assert!(cf.decrypt(9, &between).is_none());
    assert_eq!(bf.decrypt(9, &both).unwrap(), b"both");
    assert_eq!(cf.decrypt(9, &both).unwrap(), b"both");

    // Nothing more goes out until the one who left cannot read it.
    news(&mut a, watchers(9, &["p3"]));
    follow(&mut a, &mut af);
    assert!(af.encrypt(b"wait").is_none());
    let last = settle(&mut a, &mut af);
    assert_eq!(last.iter().map(|it| &*it.to).collect::<Vec<_>>(), ["p3"]);
    c.receive_share(last[0].clone());
    follow(&mut c, &mut cf);
    let after = af.encrypt(b"after").unwrap();
    assert!(bf.decrypt(9, &after).is_none());
    assert_eq!(cf.decrypt(9, &after).unwrap(), b"after");

    // Old secrets stay old, also for someone who begins again.
    c.watch(9, None);
    c.watch(9, Some(crate::ShareSize::Full));
    follow(&mut c, &mut cf);
    c.receive_share(last[0].clone());
    follow(&mut c, &mut cf);
    assert!(cf.decrypt(9, &af.encrypt(b"again").unwrap()).is_none());
}

#[test]
fn shares_have_a_connection_only_while_it_is_of_use() {
    let ([mut a, mut b, _], [mut af, mut bf, _], id) = sharing();
    b.watch(9, Some(crate::ShareSize::Small));
    let link = follow(&mut b, &mut bf).opened[0];
    b.link_described(link, "v=0".into());
    let offer = follow(&mut b, &mut bf).bodies.pop();
    assert!(matches!(offer, Some(Body::RtcSignal(it)) if it.video));
    b.watch(9, Some(crate::ShareSize::Full));
    let wants = follow(&mut b, &mut bf);
    assert!(wants.opened.is_empty() && wants.closed.is_empty());
    // They went too far away.
    news(
        &mut b,
        Body::ShareWatch(pb::ShareWatch {
            video_id: 9,
            size: pb::ShareSize::Unspecified.into(),
        }),
    );
    assert_eq!(b.state().shown().next().unwrap().0.watching, None);
    assert_eq!(follow(&mut b, &mut bf).closed, [link]);

    // A new connection never uses a secret again.
    news(&mut a, watchers(9, &["p2"]));
    settle(&mut a, &mut af);
    assert!(af.encrypt(b"first").is_some());
    let first = a.state().video.unwrap().id;
    a.link_failed(first);
    let mut replacement = Frames::new();
    let mut opened: Vec<u64> = Vec::new();
    let mut again = Vec::new();
    for _ in 0..LINK_RETRY + 5 {
        a.tick();
        let wants = follow(&mut a, &mut replacement);
        opened.extend(&wants.opened);
        again.extend(secrets(&wants));
    }
    assert_eq!(opened.len(), 1);
    assert_eq!(again.len(), 1);
    assert!(replacement.encrypt(b"second").is_some());

    a.stop_share(0);
    let wants = follow(&mut a, &mut replacement);
    assert_eq!(wants.closed, opened);
    assert!(matches!(&wants.bodies[..], [Body::ShareStop(it)] if it.share_id == id));
    assert!(replacement.encrypt(b"over").is_none());
    assert!(a.state().shares.is_empty());
    news(&mut b, share_event("p1", &id, 9, false));
    assert!(b.state().shares.is_empty());
}

fn unwatched(wants: &Wants) -> bool {
    let is_end = |it: &Body| {
        matches!(it, Body::ShareWatch(it)
            if it.video_id == 9 && it.size() == pb::ShareSize::Unspecified)
    };
    wants.bodies.iter().any(is_end)
}

#[test]
fn the_server_learns_what_nobody_watches_any_more() {
    let ([_, mut b, mut c], [_, mut bf, mut cf], _) = sharing();
    b.watch(9, Some(crate::ShareSize::Full));
    assert!(!unwatched(&follow(&mut b, &mut bf)));
    let ann = b.state().members["p1"].user;
    b.set_blocked(&[(ann, "Ann".to_string())].into());
    assert!(unwatched(&follow(&mut b, &mut bf)));

    c.watch(9, Some(crate::ShareSize::Small));
    follow(&mut c, &mut cf);
    c.watch(9, Some(crate::ShareSize::Full));
    let request = c.last_id;
    follow(&mut c, &mut cf);
    let error = Body::Error(pb::Error::default());
    c.received(&pb::Envelope::new(request, error).encode_to_vec());
    assert_eq!(c.state().shown().next().unwrap().0.watching, None);
    assert!(unwatched(&follow(&mut c, &mut cf)), "it knows of the first");
}

#[test]
fn nobody_can_show_an_old_share_again() {
    let ([mut a, mut b, _], [mut af, mut bf, _], id) = sharing();
    b.watch(9, Some(crate::ShareSize::Full));
    follow(&mut b, &mut bf);
    news(&mut a, watchers(9, &["p2"]));
    let shares = settle(&mut a, &mut af);
    b.receive_share(shares[0].clone());
    follow(&mut b, &mut bf);
    let frame = af.encrypt(b"picture").unwrap();
    news(&mut b, share_event("p1", &id, 9, false));
    news(&mut b, share_event("p1", "another", 9, true));
    b.watch(9, Some(crate::ShareSize::Full));
    b.receive_share(shares[0].clone());
    let mut later = Frames::new();
    follow(&mut b, &mut later);
    assert!(later.decrypt(9, &frame).is_none());
}

#[test]
fn shares_end_if_the_user_cannot_come_back() {
    let ([mut a, ..], ..) = sharing();
    a.state.status = Status::Refused("you are no longer a member".into());
    assert!(a.closed("gone").is_none());
    assert_eq!(a.state().sharing().count(), 0, "or the camera stays on");

    let ([mut a, ..], ..) = sharing();
    a.closed("gone");
    assert_eq!(a.state().sharing().count(), 1);
    // This one no longer has a relay.
    let ready = pb::SessionReady::default();
    a.received(&pb::Envelope::new(0, Body::SessionReady(ready)).encode_to_vec());
    assert!(!a.state().in_voice);
    assert_eq!(a.state().sharing().count(), 0);
}

#[test]
fn shares_end_with_voice_but_not_with_the_connection() {
    let ([mut a, mut b, _], [mut af, mut bf, _], id) = sharing();
    b.watch(9, Some(crate::ShareSize::Full));
    follow(&mut b, &mut bf);
    a.closed("gone");
    let share = a.state().sharing().next().unwrap();
    assert_eq!((share.number, share.place), (0, Some(0)));
    assert!(af.encrypt(b"offline").is_none());
    follow(&mut a, &mut af);
    a.state.status = Status::Online;
    a.publish_voice();
    let wants = follow(&mut a, &mut af);
    assert!(wants.bodies.iter().any(|it| matches!(it,
        Body::SharePublish(it) if it.share_id == id && it.place == 0)));
    assert_eq!(wants.opened.len(), 1);

    a.set_voice(false);
    assert!(a.state().shares.is_empty() && a.state().video.is_none());
    a.set_voice(true);
    assert!(a.state().shares.is_empty(), "nothing is shared by surprise");
    b.set_voice(false);
    assert_eq!(b.state().shown().next().unwrap().0.watching, None);
    assert!(b.state().video.is_none());

    // The server may say no.
    a.share(crate::ShareKind::Camera, false).unwrap();
    let request = a.last_id;
    let request = (request - 5..=request)
        .find(|it| a.shares.are_asked(*it))
        .unwrap();
    let refusal = Body::Error(pb::Error {
        code: "too_many_shares".into(),
        message: "only 4 things can be shared here at once".into(),
    });
    a.received(&pb::Envelope::new(request, refusal).encode_to_vec());
    assert!(a.state().shares.is_empty() && a.state().video.is_none());
    assert!(a.state().tip.is_some());
}
