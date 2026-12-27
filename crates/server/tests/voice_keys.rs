//! Measure key distribution over real sockets separately from relay throughput.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use beamspeak_core::{Frames, Identity, Output, Session, TICK};
use beamspeak_server::{Config, Server};
use futures_util::{SinkExt, StreamExt};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 12)]
#[ignore = "local release benchmark"]
async fn crowd_voice_keys() {
    const COUNT: usize = 200;
    let config = Config {
        relay: Some(beamspeak_relay::Config {
            address: "127.0.0.1".parse().unwrap(),
            port: 0,
            workers: 1,
            rules: beamspeak_relay::Rules {
                range: 20.0,
                slots: 8,
            },
        }),
        ..Default::default()
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config)
        .await
        .unwrap();
    let url = format!("ws://{}", server.local_addr().unwrap());
    tokio::spawn(server.run());
    let start = Instant::now();
    let mut clients = JoinSet::new();
    for _ in 0..COUNT {
        let url = url.clone();
        clients.spawn(async move {
            let mut session = Session::new(Identity::generate().unwrap(), None);
            let mut frames = Frames::new();
            let mut receivers = HashSet::new();
            let mut sender = None;
            let mut bytes = 0;
            let mut ticks = interval(TICK);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let (mut ws, _) = connect_async(&url).await.unwrap();
            session.join("lobby");
            session.set_voice(true);
            session.opened(&url);
            loop {
                while let Some(output) = session.poll() {
                    match output {
                        Output::Send(buf) => {
                            bytes += buf.len();
                            ws.send(Message::Binary(buf.into())).await.unwrap();
                        }
                        Output::Media {
                            sender: true,
                            voice_id,
                            key,
                            ..
                        } => {
                            frames.set_sender(voice_id, key.as_bytes());
                            sender = Some(voice_id);
                        }
                        Output::Media {
                            sender: false,
                            voice_id,
                            key,
                            ..
                        } => {
                            frames.set_receiver(voice_id, key.as_bytes());
                            receivers.insert(voice_id);
                        }
                        _ => {}
                    }
                }
                if let Some(id) = sender
                    && receivers.len() == COUNT - 1
                {
                    let packet = frames.encrypt(&id.to_be_bytes()).unwrap();
                    // Keep connections open until the last listener has its keys.
                    return (ws, frames, id, packet, bytes, start.elapsed());
                }
                tokio::select! {
                    _ = ticks.tick() => {
                        // One simultaneous distribution to the full audience.
                        let members = &session.state().members;
                        if members.values().filter(|it| it.in_voice).count() == COUNT - 1 {
                            session.tick();
                        }
                    }
                    next = ws.next() => match next.unwrap().unwrap() {
                        Message::Binary(buf) => session.received(&buf),
                        Message::Ping(_) | Message::Pong(_) => (),
                        other => panic!("unexpected frame: {other:?}"),
                    }
                }
            }
        });
    }
    let mut ready = timeout(Duration::from_secs(20), clients.join_all())
        .await
        .unwrap();
    ready.sort_by_key(|it| it.5);
    let bytes: usize = ready.iter().map(|it| it.4).sum();
    println!(
        "{COUNT} simultaneous joins from login to last key: median {:?}, p99 {:?}, max {:?}, {bytes} client bytes",
        ready[COUNT / 2].5,
        ready[COUNT * 99 / 100 - 1].5,
        ready.last().unwrap().5
    );
    let packets: Vec<_> = ready.iter().map(|it| (it.2, it.3.clone())).collect();
    let mut decoded = 0;
    for (_, frames, me, ..) in &mut ready {
        for (id, data) in &packets {
            if id != me {
                assert_eq!(frames.decrypt(*id, data).unwrap(), id.to_be_bytes());
                decoded += 1;
            }
        }
    }
    assert_eq!(decoded, COUNT * (COUNT - 1));
    println!("{decoded} directions checked");
}
