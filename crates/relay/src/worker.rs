//! Moves voice for a share of the players, on one port.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use str0m::media::{Direction, Mid, Pt};
use str0m::rtp::{RtpPacket, RtpWrite, Ssrc};
use str0m::{Event, IceConnectionState, Input, Output, Rtc};
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval};

use crate::crowd::{PlayerId, Turn};
use crate::numbers::Numbers;
use crate::port::{Arrivals, Peer, Port, Room};
use crate::relay::{Listener, Routes, Seat, Shared};
use crate::wire::{self, Wire};

/// How often to look for connections with something due.
const TICK: Duration = Duration::from_millis(5);
/// How much of one kind of work to do before looking for others.
const BATCH: usize = 256;
/// Quieter than this is not talking, in dB below full scale.
const QUIET: i8 = -50;
/// How long connecting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// More than any Opus client sends, which is 50 to 100. Everything beyond
/// would cost the server that times the number of listeners.
pub(crate) const PACKETS_PER_SECOND: u32 = 250;
/// The largest Opus frame.
pub(crate) const MAX_PAYLOAD: usize = 1275;
/// Opus timestamps count 48,000 per second, whatever the bitrate.
const CLOCK_KHZ: u32 = 48;

pub(crate) enum Work {
    Join(PlayerId, Box<Rtc>, Arc<Seat>),
    /// Give a speaker's packet to this worker's share of the listeners.
    Forward(PlayerId, Arc<RtpPacket>, Arc<Routes>),
    Stop,
}

struct Worker<'a> {
    index: usize,
    shared: &'a Shared,
    wire: Wire,
    players: HashMap<PlayerId, Player>,
}

struct Player {
    name: String,
    rtc: Rtc,
    seat: Arc<Seat>,
    joined: Instant,
    /// When the connection next needs attention.
    due: Instant,
    slots: Vec<Slot>,
    /// When this second of their speech began, and its packets so far.
    second: (Instant, u32),
}

/// One of the voices that a client receives. To the client it is a single
/// stream, whoever is speaking.
struct Slot {
    mid: Mid,
    source: Option<Source>,
    numbers: Numbers,
}

/// Packets numbered without gaps. A speaker who reconnects starts over, and
/// one who had no slot for a while has moved on.
type Source = (Turn, Ssrc);

pub(crate) fn run(index: usize, port: Port, work: mpsc::Receiver<Work>, shared: &Shared) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (wire, arrivals) = Wire::open(port, Room::VOICE).expect("nonblocking sockets");
        let worker = Worker {
            index,
            shared,
            wire,
            players: HashMap::new(),
        };
        worker.run(work, arrivals).await;
    });
}

impl Worker<'_> {
    async fn run(mut self, mut work: mpsc::Receiver<Work>, mut arrivals: Arrivals) {
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut batch = Vec::with_capacity(BATCH);
        let mut touched = Vec::new();
        loop {
            tokio::select! {
                _ = tick.tick() => self.tick(),
                () = self.wire.readable() => self.receive(),
                Some((address, packet)) = arrivals.recv() => {
                    self.take(&packet, Peer { address, tcp: true });
                }
                _ = work.recv_many(&mut batch, BATCH) => {
                    for item in batch.drain(..) {
                        match item {
                            Work::Join(id, rtc, seat) => {
                                let player = Player::new(*rtc, seat);
                                self.wire.add(&player.name, id);
                                self.players.insert(id, player);
                                touched.push(id);
                            }
                            Work::Forward(speaker, packet, routes) => {
                                self.forward(speaker, &packet, &routes, &mut touched);
                            }
                            Work::Stop => return,
                        }
                    }
                }
            }
            // Whoever got several packets is still dealt with only once.
            touched.sort_unstable();
            touched.dedup();
            for id in touched.drain(..) {
                self.drain(id);
            }
        }
    }

    fn receive(&mut self) {
        let mut buffer = [0; 2000];
        for _ in 0..BATCH {
            match self.wire.receive(&mut buffer) {
                Ok((length, from)) => self.take(&buffer[..length], from),
                Err(err) if err.kind() == ErrorKind::WouldBlock => return,
                // Someone's port has closed, which their timeout deals with.
                Err(_) => {}
            }
        }
    }

    fn take(&mut self, packet: &[u8], from: Peer) {
        let players = &mut self.players;
        if let Some(id) = self.wire.deliver(packet, from, players, |it| &mut it.rtc) {
            // Right away, as it holds only one packet of voice.
            self.drain(id);
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let due = self.players.iter().filter(|(_, player)| player.due <= now);
        let due: Vec<PlayerId> = due.map(|(id, _)| *id).collect();
        for id in due {
            if let Some(player) = self.players.get_mut(&id)
                && player.rtc.handle_input(Input::Timeout(now)).is_err()
            {
                player.rtc.disconnect();
            }
            self.drain(id);
        }

        let mut seats = self.shared.seats.lock().unwrap();
        self.players.retain(|id, player| {
            let seat = seats.get(id);
            let current = seat.is_some_and(|seat| Arc::ptr_eq(seat, &player.seat));
            let late = !player.rtc.is_connected() && player.joined.elapsed() > CONNECT_TIMEOUT;
            let stays = current && player.rtc.is_alive() && !late;
            if current && !stays {
                seats.remove(id);
            }
            stays
        });
        drop(seats);
        self.wire.keep(&self.players, |it| &it.name);
    }

    /// Carries out whatever a connection has to do.
    fn drain(&mut self, id: PlayerId) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        while player.rtc.is_alive() {
            match player.rtc.poll_output() {
                Ok(Output::Timeout(due)) => {
                    player.due = due;
                    return;
                }
                Ok(Output::Transmit(packet)) => self.wire.send(&packet),
                Ok(Output::Event(Event::RtpPacket(packet))) => {
                    if player.may_send(&packet) {
                        spread(self.shared, id, player, packet);
                    }
                }
                Ok(Output::Event(event)) => player.handle(&event),
                Err(_) => player.rtc.disconnect(),
            }
        }
    }

    fn forward(
        &mut self,
        speaker: PlayerId,
        packet: &RtpPacket,
        routes: &Routes,
        touched: &mut Vec<PlayerId>,
    ) {
        let Some(listeners) = routes.listeners.get(&speaker) else {
            return;
        };
        for listener in &listeners[self.index] {
            if let Some(player) = self.players.get_mut(&listener.id)
                && player.play(listener, packet)
            {
                touched.push(listener.id);
            }
        }
    }
}

/// Hands someone's voice to the workers of those who hear them.
fn spread(shared: &Shared, id: PlayerId, player: &Player, packet: RtpPacket) {
    // Clients that do not say how loud they are send only while talking.
    let level = packet.header.ext_vals.audio_level;
    if level.is_none_or(|level| level > QUIET) {
        player.seat.talked.store(shared.now(), Ordering::Relaxed);
    }
    let routes = Arc::clone(&shared.routes.read().unwrap());
    let Some(listeners) = routes.listeners.get(&id) else {
        return;
    };
    let packet = Arc::new(packet);
    for (worker, listeners) in shared.workers.iter().zip(listeners) {
        if !listeners.is_empty() {
            let work = Work::Forward(id, Arc::clone(&packet), Arc::clone(&routes));
            let _ = worker.try_send(work);
        }
    }
}

impl Player {
    fn new(mut rtc: Rtc, seat: Arc<Seat>) -> Self {
        let now = Instant::now();
        Self {
            name: wire::name(&mut rtc),
            rtc,
            seat,
            joined: now,
            due: now,
            slots: Vec::new(),
            second: (now, 0),
        }
    }

    fn may_send(&mut self, packet: &RtpPacket) -> bool {
        let (began, packets) = &mut self.second;
        if packet.timestamp.saturating_duration_since(*began) >= Duration::from_secs(1) {
            (*began, *packets) = (packet.timestamp, 0);
        }
        *packets += 1;
        *packets <= PACKETS_PER_SECOND && packet.payload.len() <= MAX_PAYLOAD
    }

    fn handle(&mut self, event: &Event) {
        match event {
            Event::MediaAdded(media) if media.direction == Direction::SendOnly => {
                self.slots.push(Slot::new(media.mid));
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.rtc.disconnect();
            }
            _ => {}
        }
    }

    /// Sends a packet through a slot, and returns whether that worked.
    fn play(&mut self, listener: &Listener, packet: &RtpPacket) -> bool {
        // Before the connection stands, voice would only pile up.
        if !self.rtc.is_connected() {
            return false;
        }
        let Some(slot) = self.slots.get_mut(listener.slot) else {
            return false;
        };
        let Some(pt) = opus(&self.rtc, slot.mid) else {
            return false;
        };
        let source = (listener.turn, packet.header.ssrc);
        let (theirs, time) = (*packet.seq_no, packet.header.timestamp);
        let numbers = slot.renumber(source, theirs, time, packet.timestamp);
        let Some((sequence, time, starts)) = numbers else {
            return false;
        };
        let payload = Arc::clone(&packet.payload);
        let write = RtpWrite::new(pt, sequence.into(), time, packet.timestamp, payload);
        let mut api = self.rtc.direct_api();
        let Some(stream) = api.stream_tx_by_mid(slot.mid, None) else {
            return false;
        };
        stream.write_rtp(write.marker(starts).csrc(&[listener.turn.speaker]));
        true
    }
}

/// The number this client uses for Opus.
fn opus(rtc: &Rtc, mid: Mid) -> Option<Pt> {
    rtc.media(mid)?.remote_pts().first().copied()
}

impl Slot {
    fn new(mid: Mid) -> Self {
        Self {
            mid,
            source: None,
            numbers: Numbers::new(CLOCK_KHZ),
        }
    }

    /// Continues this slot's numbering with a packet from `source`. Returns
    /// the numbers to send it under, and whether the source has just changed.
    ///
    /// No number is ever used for two packets: encryption depends on that.
    fn renumber(
        &mut self,
        source: Source,
        theirs: u64,
        time: u32,
        now: Instant,
    ) -> Option<(u64, u32, bool)> {
        let changed = self.source != Some(source);
        if changed {
            // A straggler from whoever had this slot before.
            if self
                .source
                .is_some_and(|(turn, _)| source.0.since < turn.since)
            {
                return None;
            }
            self.source = Some(source);
            self.numbers.begin(theirs, time, now);
        }
        let (sequence, time) = self.numbers.next(theirs, time, now)?;
        Some((sequence, time, changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_number_all_speakers_as_one_stream() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut slot = Slot::new("0".into());
        let turn = |speaker, since| Turn { speaker, since };
        let (ann, bob) = ((turn(1, 1), 100.into()), (turn(2, 2), 200.into()));

        let (first, time, starts) = slot.renumber(ann, 70_000, 5_000, at(0)).unwrap();
        assert_eq!((first, starts), (1, true));
        let lost_two = slot.renumber(ann, 70_003, 5_000 + 3 * 960, at(60));
        assert_eq!(lost_two, Some((4, time + 3 * 960, false)));
        let late = slot.renumber(ann, 70_002, 5_000 + 2 * 960, at(61));
        assert_eq!(late, Some((3, time + 2 * 960, false)));

        // Bob takes over 100 ms later, with lower numbers.
        let bobs = slot.renumber(bob, 10, 9_000, at(160));
        assert_eq!(bobs, Some((5, time + 3 * 960 + 100 * 48, true)));
        assert_eq!(slot.renumber(bob, 9, 8_040, at(161)), None);
        assert_eq!(slot.renumber(ann, 70_004, 0, at(162)), None);

        // Bob reconnects and starts over.
        let again = slot.renumber((bob.0, 201.into()), 0, 0, at(180)).unwrap();
        assert_eq!((again.0, again.2), (6, true));

        // Ann returns. What she said meanwhile is not a gap.
        let ann = (turn(1, 3), 100.into());
        let back = slot.renumber(ann, 70_900, 0, at(200)).unwrap();
        assert_eq!((back.0, back.2), (7, true));
    }
}
