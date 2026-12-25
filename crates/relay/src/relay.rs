//! What the game server holds on to.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use str0m::change::SdpOffer;
use str0m::crypto::{CryptoProvider, from_feature_flags};
use str0m::net::TcpType;
use str0m::{Candidate, Rtc};
use tokio::sync::mpsc;

use crate::crowd::{Crowd, PlayerId, Rules, Turn};
use crate::port::{Entrance, Port};
use crate::worker::{self, Work};

/// How often to decide who hears whom. Also how late the start of a sentence
/// may be noticed.
const ASSIGN_EVERY: Duration = Duration::from_millis(40);
/// Pauses shorter than this do not cost speakers their slot.
const PAUSE: Duration = Duration::from_millis(600);
/// Work waiting for a worker. Beyond this it is overloaded and loses voice,
/// which beats delaying it.
const BACKLOG: usize = 8192;

#[derive(Debug, Clone)]
pub struct Config {
    /// Where clients reach this machine. It may belong to a router that
    /// forwards the ports.
    pub address: IpAddr,
    /// The first worker's port, for UDP and also for TCP if nothing else uses
    /// that. The others take those after it. 0 lets the system choose.
    pub port: u16,
    /// Threads that move voice. Players are divided among them.
    pub workers: usize,
    pub rules: Rules,
}

/// Runs until dropped.
pub struct Relay {
    shared: Arc<Shared>,
    entrances: Vec<Entrance>,
    crypto: Arc<CryptoProvider>,
}

pub(crate) struct Shared {
    /// Tells times apart.
    pub start: Instant,
    pub workers: Vec<mpsc::Sender<Work>>,
    pub seats: Mutex<HashMap<PlayerId, Arc<Seat>>>,
    pub routes: RwLock<Arc<Routes>>,
    crowd: Mutex<Crowd>,
}

/// A connected player, as seen by everyone but their worker.
pub(crate) struct Seat {
    /// When they last talked, in milliseconds since the start. 0 for never.
    pub talked: AtomicU64,
}

/// Who gets each speaker's voice, decided all at once and never changed.
#[derive(Default)]
pub(crate) struct Routes {
    /// By speaker, then by the listeners' worker.
    pub listeners: HashMap<PlayerId, Vec<Vec<Listener>>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Listener {
    pub id: PlayerId,
    pub slot: usize,
    pub turn: Turn,
}

impl Relay {
    pub fn start(config: Config) -> Result<Self> {
        ensure!(config.workers > 0, "voice needs a worker");
        ensure!(config.rules.range > 0.0, "voices must carry some distance");
        let mut entrances = Vec::new();
        let mut workers = Vec::new();
        let mut waiting = Vec::new();
        for index in 0..config.workers {
            let port = match config.port {
                0 => 0,
                first => u16::try_from(index)
                    .ok()
                    .and_then(|index| first.checked_add(index))
                    .context("too few ports for the workers")?,
            };
            let port = Port::bind(SocketAddr::new(config.address, port))
                .with_context(|| format!("cannot use UDP port {port}"))?;
            entrances.push(port.entrance);
            let (sender, work) = mpsc::channel(BACKLOG);
            workers.push(sender);
            waiting.push((port, work));
        }
        let shared = Arc::new(Shared {
            start: Instant::now(),
            workers,
            seats: Mutex::default(),
            routes: RwLock::default(),
            crowd: Mutex::new(Crowd::new(config.rules)),
        });
        for (index, (port, work)) in waiting.into_iter().enumerate() {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name(format!("voice-{index}"))
                .spawn(move || worker::run(index, port, work, &shared))?;
        }
        let director = Arc::downgrade(&shared);
        thread::Builder::new()
            .name("voice-routes".into())
            .spawn(move || {
                while let Some(shared) = director.upgrade() {
                    let start = Instant::now();
                    shared.assign();
                    drop(shared);
                    thread::sleep(ASSIGN_EVERY.saturating_sub(start.elapsed()));
                }
            })?;
        Ok(Self {
            shared,
            entrances,
            crypto: Arc::new(from_feature_flags()),
        })
    }

    /// Where clients send their voice.
    pub fn entrances(&self) -> &[Entrance] {
        &self.entrances
    }

    /// Connects a player, replacing their previous connection. Takes their
    /// client's SDP offer and returns the answer.
    ///
    /// The offer needs one audio track to send, and one to receive for every
    /// voice to hear at once. Call this only for players who have logged in.
    pub fn join(&self, id: PlayerId, offer: &str) -> Result<String> {
        let offer = SdpOffer::from_sdp_string(offer).context("bad offer")?;
        let worker = self.shared.worker_of(id);
        let mut rtc = Rtc::builder()
            .set_crypto_provider(Arc::clone(&self.crypto))
            .set_ice_lite(true)
            .set_rtp_mode(true)
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        let Entrance { address, tcp } = self.entrances[worker];
        rtc.add_local_candidate(Candidate::host(address, "udp")?);
        if tcp {
            let candidate = Candidate::builder().tcp().host(address);
            rtc.add_local_candidate(candidate.tcptype(TcpType::Passive).build()?);
        }
        let answer = rtc.sdp_api().accept_offer(offer)?;
        let seat = Arc::new(Seat {
            talked: AtomicU64::new(0),
        });
        let work = Work::Join(id, Box::new(rtc), Arc::clone(&seat));
        // Workers must not see one without the other: they drop players who
        // have no seat.
        let mut seats = self.shared.seats.lock().unwrap();
        self.shared.workers[worker]
            .try_send(work)
            .context("the voice server is overloaded")?;
        seats.insert(id, seat);
        drop(seats);
        Ok(answer.to_sdp_string())
    }

    /// Disconnects a player and forgets where they are.
    pub fn leave(&self, id: PlayerId) {
        self.shared.crowd.lock().unwrap().remove(id);
        // Workers drop players who have no seat.
        self.shared.seats.lock().unwrap().remove(&id);
    }

    pub fn is_connected(&self, id: PlayerId) -> bool {
        self.shared.seats.lock().unwrap().contains_key(&id)
    }

    /// Changes where players are and whom they may hear. Move everyone in one
    /// call per game tick.
    pub fn update<T>(&self, change: impl FnOnce(&mut Crowd) -> T) -> T {
        change(&mut self.shared.crowd.lock().unwrap())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl Shared {
    pub fn worker_of(&self, id: PlayerId) -> usize {
        id as usize % self.workers.len()
    }

    /// Milliseconds since the start, never 0.
    pub fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }

    fn assign(&self) {
        let now = self.now();
        let recent = now.saturating_sub(PAUSE.as_millis() as u64).max(1);
        let seats = self.seats.lock().unwrap().clone();
        let talks = |id| {
            let seat = seats.get(&id);
            seat.is_some_and(|seat| seat.talked.load(Ordering::Relaxed) >= recent)
        };
        let mut listeners: HashMap<PlayerId, Vec<Vec<Listener>>> = HashMap::new();
        for (id, slots) in self.crowd.lock().unwrap().assign(talks) {
            if !seats.contains_key(&id) {
                continue;
            }
            for (slot, turn) in slots.iter().enumerate() {
                if let Some(turn) = *turn {
                    let by_worker = listeners
                        .entry(turn.speaker)
                        .or_insert_with(|| vec![Vec::new(); self.workers.len()]);
                    by_worker[self.worker_of(id)].push(Listener { id, slot, turn });
                }
            }
        }
        let routes = Arc::new(Routes { listeners });
        let old = std::mem::replace(&mut *self.routes.write().unwrap(), routes);
        // Takes a while, so not while workers wait.
        drop(old);
    }

    fn stop(&self) {
        for worker in &self.workers {
            // A full queue is drained within moments.
            while let Err(mpsc::error::TrySendError::Full(_)) = worker.try_send(Work::Stop) {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
