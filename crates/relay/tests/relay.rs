//! Real connections over loopback.

#[path = "../examples/client/mod.rs"]
mod client;

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::thread::sleep;
use std::time::{Duration, Instant};

use beamspeak_relay::{Config, Place, PlayerId, Relay, Rules};
use client::Client;

const IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SLOTS: usize = 2;

struct World {
    relay: Relay,
    start: Instant,
    clients: Vec<Client>,
}

impl World {
    /// One player per position, numbered from 1, all talking.
    fn new(places: &[f32]) -> Self {
        let rules = Rules {
            range: 10.0,
            slots: SLOTS,
        };
        let config = Config {
            address: IP,
            port: 0,
            workers: 2,
            rules,
        };
        let relay = Relay::start(config).unwrap();
        let start = Instant::now();
        let mut world = Self {
            relay,
            start,
            clients: Vec::new(),
        };
        for (id, &x) in (1..).zip(places) {
            world.connect(id);
            world.place(id, x);
        }
        world.play(100);
        assert!(world.clients.iter().all(Client::is_connected));
        world
    }

    fn connect(&mut self, id: PlayerId) {
        self.connect_from(id, 0);
    }

    fn connect_from(&mut self, id: PlayerId, port: u16) {
        let client = Client::join(&self.relay, id, (IP, port).into(), SLOTS, self.start);
        self.clients.retain(|client| client.id != id);
        self.clients.push(client);
    }

    fn place(&self, id: PlayerId, x: f32) {
        let position = [x, 0.0, 0.0];
        self.relay
            .update(|crowd| crowd.place(id, Place { room: 0, position }));
    }

    /// Everyone talks for this many packets. Returns whom each player heard
    /// in the second half.
    fn play(&mut self, packets: usize) -> Vec<(PlayerId, BTreeSet<PlayerId>)> {
        let mut heard = vec![BTreeSet::new(); self.clients.len()];
        for index in 0..packets {
            for client in &mut self.clients {
                client.speak(true);
            }
            for _ in 0..10 {
                for (client, heard) in self.clients.iter_mut().zip(&mut heard) {
                    client.run(|voice| {
                        assert_eq!(voice.speaker, voice.announced);
                        if index > packets / 2 {
                            heard.insert(voice.speaker);
                        }
                    });
                }
                sleep(Duration::from_millis(2));
            }
        }
        let ids = self.clients.iter().map(|client| client.id);
        ids.zip(heard).collect()
    }

    fn heard_by(&mut self, id: PlayerId) -> Vec<PlayerId> {
        let mut all = self.play(40).into_iter();
        let (_, heard) = all.find(|(player, _)| *player == id).unwrap();
        heard.into_iter().collect()
    }
}

#[test]
fn walking_changes_who_is_heard() {
    let mut world = World::new(&[0.0, 1.0, 2.0, 3.0, 50.0]);
    assert_eq!(world.heard_by(1), [2, 3]);
    assert_eq!(world.heard_by(5), []);
    world.place(1, 51.0);
    assert_eq!(world.heard_by(1), [5]);
    assert_eq!(world.heard_by(5), [1]);
}

#[test]
fn leaving_and_reconnecting() {
    let mut world = World::new(&[0.0, 1.0]);
    assert_eq!(world.heard_by(1), [2]);

    // A new connection for the same player takes over from the old one.
    world.connect(2);
    world.play(50);
    assert_eq!(world.heard_by(1), [2]);
    assert_eq!(world.heard_by(2), [1]);

    world.relay.leave(2);
    assert!(!world.relay.is_connected(2));
    assert_eq!(world.heard_by(1), []);
}

/// Routers and systems hand ports to someone else before the relay notices
/// that their last user is gone.
#[test]
fn a_port_can_change_hands() {
    let mut world = World::new(&[0.0, 1.0, 2.0]);
    let gone = world.clients.pop().unwrap();
    let port = gone.address.port();
    drop(gone);
    world.connect_from(5, port);
    world.place(3, 100.0);
    world.place(5, 2.0);
    world.play(50);
    assert_eq!(world.heard_by(1), [2, 5]);
    assert_eq!(world.heard_by(5), [1, 2]);
}

#[test]
fn voice_flows_without_udp() {
    let mut world = World::new(&[0.0, 1.0]);
    let client = Client::join_over_tcp(&world.relay, 3, SLOTS, world.start);
    world.clients.push(client);
    world.place(3, 2.0);
    world.play(50);
    assert_eq!(world.heard_by(3), [1, 2]);
    assert_eq!(world.heard_by(1), [2, 3]);
}

/// Networks deliver packets in bunches.
#[test]
fn bursts_arrive_complete() {
    const BURSTS: usize = 20;
    const SIZE: usize = 5;
    let mut world = World::new(&[0.0, 1.0]);
    let mut heard = 0;
    for _ in 0..BURSTS {
        for _ in 0..SIZE {
            world.clients[0].speak(true);
            world.clients[0].run(|_| {});
        }
        for _ in 0..10 {
            world.clients[0].run(|_| {});
            world.clients[1].run(|_| heard += 1);
            sleep(Duration::from_millis(5));
        }
    }
    assert!(heard >= BURSTS * SIZE - 2, "only {heard}");
}

#[test]
fn bad_offers_are_refused() {
    let world = World::new(&[]);
    assert!(world.relay.join(1, "nonsense").is_err());
    assert!(!world.relay.is_connected(1));
}
