use super::*;
use beamspeak_pass::Issuer;
use std::time::{Duration, Instant, SystemTime};

const ADDRESS: &str = "chat.example:443";
const ALICE: [u8; 32] = [1; 32];
const BOB: [u8; 32] = [2; 32];

struct Device {
    identity: Identity,
    user: [u8; 32],
    grant: Grant,
}

impl Device {
    fn new(user: [u8; 32], name: &str) -> Self {
        let issuer = Issuer::from_seed([73; 32]);
        let identity = Identity::generate().unwrap();
        let pass = issuer.issue(
            identity.public_key(),
            Some((user, name)),
            &["wss://chat.example", "wss://away.example"],
            SystemTime::now() + Duration::from_secs(900),
        );
        let proofs = vec![issuer.issue(
            identity.public_key(),
            Some((user, name)),
            &["wss://chat.example"],
            SystemTime::now() + Duration::from_secs(900),
        )];
        let grant = Grant {
            proofs,
            pass,
            issuer: issuer.public_key().to_bytes(),
            name: name.into(),
            prekeys: 0,
        };
        Self {
            identity,
            grant,
            user,
        }
    }

    fn publish(&self) -> pb::Prekey {
        let (private, public) = crate::keys::pair();
        let slot = prekey(&self.grant.issuer, &public);
        self.identity
            .save(&slot, &*private, now() + 60_000)
            .unwrap();
        pb::Prekey {
            device: self.identity.public_key().to_vec().into(),
            key: public.to_vec().into(),
        }
    }

    fn read(&self, event: &pb::TextEvent) -> Option<String> {
        let letter = open(&self.identity, ADDRESS, &self.grant, &self.user, event)?;
        assert!(letter.files.is_empty());
        Some(letter.text)
    }
}

fn setup(devices: &[&Device], limit: Limit) -> (Waiting, pb::KeyAnswer) {
    let mut people = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (i, device) in devices.iter().enumerate() {
        people.insert(device.user, device.grant.name.clone());
        let owner = owners.entry(device.user).or_insert_with(|| pb::KeyOwner {
            account: device.user.to_vec().into(),
            handle: device.grant.name.clone(),
            keys: vec![],
        });
        if i != 0 {
            owner.keys.push(device.publish());
        }
    }
    let ids = people
        .keys()
        .map(|id| hex(id))
        .collect::<Vec<_>>()
        .join(" ");
    let scope = format!("direct/{}", hex(&Sha256::digest(ids)));
    let waiting = Waiting {
        scope,
        people,
        id: [0; 32],
        request: None,
        messages: vec![],
        started: 0,
        limit: Some(limit),
    };
    (
        waiting,
        pb::KeyAnswer {
            people: owners.into_values().collect(),
            ..Default::default()
        },
    )
}

#[test]
fn a_surviving_signing_key_does_not_imply_a_surviving_archive() {
    let mut device = Device::new(BOB, "Bob");
    device.grant.prekeys = pb::MAX_PREKEYS;
    let request = device.identity.refill(&device.grant).unwrap().unwrap();
    let decoded = pb::KeyRequest::decode(&request[..]).unwrap();
    assert!(decoded.replace);
    assert_eq!(decoded.publish.len(), pb::MAX_PREKEYS);
    let reply = pb::KeyAnswer {
        published: pb::MAX_PREKEYS as u32,
        ..Default::default()
    };
    device
        .identity
        .refilled(&request, &reply.encode_to_vec())
        .unwrap();
    assert!(device.identity.refill(&device.grant).unwrap().is_none());
    device.identity = Identity::from_seed(device.identity.seed());
    let request = device.identity.refill(&device.grant).unwrap().unwrap();
    assert!(pb::KeyRequest::decode(&request[..]).unwrap().replace);
}

#[test]
fn concurrent_refills_discard_only_unpublished_keys() {
    let alice = Device::new(ALICE, "Alice");
    let request = alice.identity.refill(&alice.grant).unwrap().unwrap();
    let answer = pb::KeyAnswer {
        published: 7,
        ..Default::default()
    };
    alice
        .identity
        .refilled(&request, &answer.encode_to_vec())
        .unwrap();
    let request = pb::KeyRequest::decode(&request[..]).unwrap();
    assert_eq!(request.publish.len(), pb::MAX_PREKEYS);
    for (i, public) in request.publish.iter().enumerate() {
        let slot = prekey(&alice.grant.issuer, public);
        assert_eq!(alice.identity.load(&slot).is_some(), i < 7);
    }
    let expired = request.publish[0].clone();
    let answer = pb::KeyAnswer {
        published: 7,
        unused: vec![expired.clone()],
        ..Default::default()
    };
    alice
        .identity
        .refilled(&request.encode_to_vec(), &answer.encode_to_vec())
        .unwrap();
    assert!(
        alice
            .identity
            .load(&prekey(&alice.grant.issuer, &expired))
            .is_none()
    );
}

fn start(alice: &Device, waiting: &Waiting, answer: &pb::KeyAnswer) -> Option<Sender> {
    Sender::start(
        &alice.identity,
        ADDRESS,
        &alice.grant,
        waiting,
        &answer.encode_to_vec(),
    )
}

fn say(sender: &mut Sender, alice: &Device, text: &str) -> pb::TextEvent {
    let content = pb::Letter {
        text: text.into(),
        ..Default::default()
    };
    let letter = sender.encrypt(&alice.identity, ADDRESS, &content).unwrap();
    pb::TextEvent {
        handle: alice.grant.name.clone(),
        user: alice.user.to_vec().into(),
        scope: letter.scope.clone(),
        number: sender.group.message_index().into(),
        sealed: Some(Box::new(letter)),
        timestamp_ms: now() as i64,
        ..Default::default()
    }
}

#[test]
fn unread_messages_kept_forever_survive_late_startup() {
    let alice = Device::new(ALICE, "Alice");
    let mut bob = Device::new(BOB, "Bob");
    bob.grant.prekeys = 0;
    let request = bob.identity.refill(&bob.grant).unwrap().unwrap();
    let request = pb::KeyRequest::decode(&request[..]).unwrap();
    let key = &request.publish[0];
    let (waiting, mut answer) = setup(&[&alice, &bob], Limit::Forever);
    answer.people[1].keys[0].key = key.clone();
    let mut sender = start(&alice, &waiting, &answer).unwrap();
    let event = say(&mut sender, &alice, "first read in a year");
    let restart = |device: &mut Device| {
        let archive = device.identity.archive.clone();
        archive.prune(now() + 365 * 86_400_000);
        device.identity = Identity::from_seed(device.identity.seed());
        device.identity.archive = archive;
    };
    restart(&mut bob);
    assert_eq!(bob.read(&event).as_deref(), Some("first read in a year"));
    assert!(bob.identity.load(&prekey(&bob.grant.issuer, key)).is_none());
    restart(&mut bob);
    assert_eq!(bob.read(&event).as_deref(), Some("first read in a year"));
}

#[test]
fn offline_group_members_can_start_on_any_page_and_read_mentions() {
    let alice = Device::new(ALICE, "Alice");
    let other = Device::new(ALICE, "Alice");
    let bob = Device::new(BOB, "Bob");
    let carol = Device::new([3; 32], "Carol");
    let (waiting, answer) = setup(&[&alice, &other, &bob, &carol], Limit::Seconds(86400));
    let mut session = start(&alice, &waiting, &answer).unwrap();
    let first = say(&mut session, &alice, "leave at dawn");
    let second = say(&mut session, &alice, "bring the boat @Bob");
    let bytes = second.encode_to_vec();
    assert!(!bytes.windows(8).any(|part| part == b"the boat"));
    assert!(!bytes.windows(12).any(|part| part == b"away.example"));
    let letter = second.sealed.as_ref().unwrap();
    assert_eq!(letter.mentions, ["Bob"]);
    assert_eq!(letter.keys.len(), 3);
    let mut copy = second.clone();
    copy.origin = std::mem::replace(&mut copy.scope, format!("inbox/{}", hex(&BOB)));
    assert_eq!(bob.read(&copy).unwrap(), "bring the boat @Bob");
    assert_eq!(carol.read(&copy), None);
    for device in [&alice, &other, &bob, &carol] {
        assert_eq!(device.read(&second).unwrap(), "bring the boat @Bob");
        assert_eq!(device.read(&first).unwrap(), "leave at dawn");
    }
    for device in [&other, &bob, &carol] {
        let public = device.identity.public_key();
        let key = letter
            .keys
            .iter()
            .find(|it| it.device == public[..])
            .unwrap();
        assert!(
            device
                .identity
                .load(&prekey(&device.grant.issuer, &key.prekey))
                .is_none()
        );
    }
    assert!(Device::new(BOB, "Bob").read(&second).is_none());
    let mut restarted = bob.identity.clone();
    restarted.transient = Default::default();
    assert!(open(&restarted, ADDRESS, &bob.grant, &BOB, &first).is_some());
    restarted.archive_key.fill(0);
    assert!(open(&restarted, ADDRESS, &bob.grant, &BOB, &first).is_none());
}

#[test]
fn no_fallback_or_unverified_recipient() {
    let alice = Device::new(ALICE, "Alice");
    let bob = Device::new(BOB, "Bob");
    let (waiting, mut answer) = setup(&[&alice, &bob], Limit::Nothing);
    let mut direct = Direct {
        participants: vec![(ALICE, "Alice".into()), (BOB, "Bob".into())],
        ..Default::default()
    };
    assert!(matches!(
        direct.audience(&waiting.scope, &ALICE, "Alice"),
        Some(Audience::People(_))
    ));
    direct.participants[1].1 = "Bob/agent".into();
    assert!(direct.audience(&waiting.scope, &ALICE, "Alice").is_none());
    answer.people[1].handle = "Carol".into();
    assert!(start(&alice, &waiting, &answer).is_none());
    answer.people[1].handle = "Bob".into();
    answer.people[1].keys.clear();
    assert!(start(&alice, &waiting, &answer).is_none());
    answer.people.pop();
    assert!(start(&alice, &waiting, &answer).is_none());
}

#[test]
fn private_messages_are_bound_to_the_sender_server_and_room() {
    let alice = Device::new(ALICE, "Alice");
    let bob = Device::new(BOB, "Bob");
    let (waiting, answer) = setup(&[&alice, &bob], Limit::Nothing);
    let mut session = start(&alice, &waiting, &answer).unwrap();
    let event = say(&mut session, &alice, "only here");
    assert!(open(&bob.identity, "away.example:443", &bob.grant, &BOB, &event).is_none());
    let mut changed = event.clone();
    changed.handle = "Carol".into();
    assert_eq!(bob.read(&changed), None);
    changed = event.clone();
    changed.scope = "direct/elsewhere".into();
    assert_eq!(bob.read(&changed), None);
    changed = event.clone();
    changed.sealed.as_mut().unwrap().mentions.push("Bob".into());
    assert_eq!(bob.read(&changed), None);
    changed = event.clone();
    changed.sealed.as_mut().unwrap().archive_until_ms = u64::MAX;
    assert_eq!(bob.read(&changed), None);
    assert_eq!(bob.read(&event).unwrap(), "only here");
    let mut restarted = bob.identity.clone();
    restarted.transient = Default::default();
    assert!(open(&restarted, ADDRESS, &bob.grant, &BOB, &event).is_none());
    for _ in 1..MESSAGES {
        say(&mut session, &alice, "next");
    }
    assert!(!session.current(&waiting.scope, ADDRESS, &alice.grant, &waiting.people));
}

#[test]
#[ignore = "local release benchmark"]
fn message_cost() {
    let alice = Device::new(ALICE, "Alice");
    for n in [2, 10] {
        let others: Vec<_> = (2..=n)
            .map(|i| Device::new([i; 32], &format!("member{i}")))
            .collect();
        let devices: Vec<_> = std::iter::once(&alice).chain(&others).collect();
        let mut setup_cost = Vec::new();
        let mut send_cost = Vec::new();
        let mut read_cost = Vec::new();
        let mut size = 0;
        let message = "x".repeat(100);
        for _ in 0..100 {
            let (waiting, answer) = setup(&devices, Limit::Seconds(86400));
            let start_time = Instant::now();
            let mut sender = start(&alice, &waiting, &answer).unwrap();
            setup_cost.push(start_time.elapsed());
            for _ in 0..10 {
                let t = Instant::now();
                let event = say(&mut sender, &alice, &message);
                send_cost.push(t.elapsed());
                size = event.encoded_len();
                let t = Instant::now();
                assert_eq!(others[0].read(&event).as_deref(), Some(message.as_str()));
                read_cost.push(t.elapsed());
            }
        }
        println!("{n} people, {size} event bytes");
        for (label, mut costs) in [
            ("setup", setup_cost),
            ("send", send_cost),
            ("read", read_cost),
        ] {
            costs.sort();
            println!(
                "{label}: p50 {:?}, p99 {:?}",
                costs[costs.len() / 2],
                costs[99 * costs.len() / 100 - 1]
            );
        }
    }
}

#[test]
fn files_are_named_outside_for_the_server_and_inside_with_their_keys() {
    let alice = Device::new(ALICE, "Alice");
    let bob = Device::new(BOB, "Bob");
    let (waiting, answer) = setup(&[&alice, &bob], Limit::Forever);
    let mut sender = start(&alice, &waiting, &answer).unwrap();
    let content = pb::Letter {
        text: String::new(),
        files: vec![pb::Attachment {
            content: Some(pb::File {
                id: vec![1; 16].into(),
                key: vec![2; 32].into(),
                size: 5,
            }),
            name: "secret plan.txt".into(),
            ..Default::default()
        }],
    };
    let mut event = say(&mut sender, &alice, "");
    let letter = sender.encrypt(&alice.identity, ADDRESS, &content).unwrap();
    assert_eq!(letter.files, [vec![1; 16]]);
    let bytes = letter.encode_to_vec();
    for secret in [&b"secret plan"[..], &[2; 32]] {
        assert!(!bytes.windows(secret.len()).any(|it| it == secret));
    }
    event.sealed = Some(Box::new(letter));
    let read = |event: &pb::TextEvent| open(&bob.identity, ADDRESS, &bob.grant, &bob.user, event);
    assert_eq!(read(&event), Some(content));
    event.sealed.as_mut().unwrap().files.clear();
    assert_eq!(read(&event), None);
}
