//! Moves voice for a share of the players, on one UDP port.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use socket2::{Domain, Socket, Type};
use str0m::ice::StunMessage;
use str0m::media::{Direction, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpPacket, RtpWrite, Ssrc};
use str0m::{Event, IceConnectionState, Input, Output, Rtc};
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval};

use crate::crowd::{PlayerId, Turn};
use crate::relay::{Listener, Routes, Seat, Shared};

/// How often to look for connections with something due.
const TICK: Duration = Duration::from_millis(5);
/// How much of one kind of work to do before looking for others.
const BATCH: usize = 256;
/// Holds a burst from everyone at once.
const SOCKET_BUFFER: usize = 8 << 20;
/// Quieter than this is not talking, in dB below full scale.
const QUIET: i8 = -50;
/// How long connecting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// More than any Opus client sends, which is 50 to 100. Everything beyond
/// would cost the server that times the number of listeners.
const PACKETS_PER_SECOND: u32 = 250;
/// The largest Opus frame.
const MAX_PAYLOAD: usize = 1275;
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
    socket: tokio::net::UdpSocket,
    address: SocketAddr,
    players: HashMap<PlayerId, Player>,
    /// Players by the name their connection checks carry.
    names: HashMap<String, PlayerId>,
    /// Whose packets come from where, as learned from those checks.
    sources: HashMap<SocketAddr, PlayerId>,
}

struct Player {
    /// Random, and new for every connection.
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
    /// What to add to the source's numbers.
    sequence_offset: u64,
    time_offset: u32,
    /// The first number given to the source.
    first: u64,
    /// The last packet sent.
    sequence: u64,
    time: u32,
    sent: Instant,
}

/// Packets numbered without gaps. A speaker who reconnects starts over, and
/// one who had no slot for a while has moved on.
type Source = (Turn, Ssrc);

/// Opens a UDP port for others to reach at `address`, which may belong to a
/// router in front of this machine. Otherwise replies come from there too.
pub fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    match bind_exactly(address) {
        // The address is that of a router in front of this machine.
        Err(err) if err.kind() == ErrorKind::AddrNotAvailable => {
            let any: IpAddr = match address {
                SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
            };
            bind_exactly(SocketAddr::new(any, address.port()))
        }
        result => result,
    }
}

fn bind_exactly(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    // The system may allow less.
    socket.set_recv_buffer_size(SOCKET_BUFFER)?;
    socket.set_send_buffer_size(SOCKET_BUFFER)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

pub(crate) fn run(
    index: usize,
    socket: UdpSocket,
    address: SocketAddr,
    work: mpsc::Receiver<Work>,
    shared: &Shared,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let socket = tokio::net::UdpSocket::from_std(socket).expect("a nonblocking socket");
        let worker = Worker {
            index,
            shared,
            socket,
            address,
            players: HashMap::new(),
            names: HashMap::new(),
            sources: HashMap::new(),
        };
        worker.run(work).await;
    });
}

impl Worker<'_> {
    async fn run(mut self, mut work: mpsc::Receiver<Work>) {
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut batch = Vec::with_capacity(BATCH);
        let mut touched = Vec::new();
        loop {
            tokio::select! {
                _ = tick.tick() => self.tick(),
                _ = self.socket.readable() => self.receive(),
                _ = work.recv_many(&mut batch, BATCH) => {
                    for item in batch.drain(..) {
                        match item {
                            Work::Join(id, rtc, seat) => {
                                let player = Player::new(*rtc, seat);
                                self.names.insert(player.name.clone(), id);
                                self.players.insert(id, player);
                                // Whatever they connected from before.
                                self.sources.retain(|_, player| *player != id);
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
            let (length, source) = match self.socket.try_recv_from(&mut buffer) {
                Ok(received) => received,
                Err(err) if err.kind() == ErrorKind::WouldBlock => return,
                // Someone's port has closed, which their timeout deals with.
                Err(_) => continue,
            };
            let packet = &buffer[..length];
            let Ok(contents) = packet.try_into() else {
                continue;
            };
            let receive = Receive {
                proto: Protocol::Udp,
                source,
                destination: self.address,
                contents,
            };
            let input = Input::Receive(Instant::now(), receive);
            // Checks go by name. Their address may have belonged to someone
            // else a moment ago.
            let check = StunMessage::parse(packet).ok();
            let id = match &check {
                Some(check) => {
                    let name = check.split_username().map(|(ours, _)| ours);
                    name.and_then(|name| self.names.get(name)).copied()
                }
                None => self.sources.get(&source).copied(),
            };
            if let Some(id) = id
                && let Some(player) = self.players.get_mut(&id)
                && player.rtc.accepts(&input)
            {
                if check.is_some() {
                    self.sources.insert(source, id);
                }
                if player.rtc.handle_input(input).is_err() {
                    player.rtc.disconnect();
                }
                // Right away, as it holds only one packet of voice.
                self.drain(id);
            }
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
        let before = self.players.len();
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
        if self.players.len() < before {
            self.sources.retain(|_, id| self.players.contains_key(id));
        }
        if self.names.len() > self.players.len() {
            self.names.retain(|name, id| {
                let player = self.players.get(id);
                player.is_some_and(|player| player.name == *name)
            });
        }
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
                Ok(Output::Transmit(packet)) => {
                    // Lost if the system is overloaded. Voice cannot wait.
                    let _ = self
                        .socket
                        .try_send_to(&packet.contents, packet.destination);
                }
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
            name: rtc.direct_api().local_ice_credentials().ufrag,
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
            sequence_offset: 0,
            time_offset: 0,
            first: 1,
            sequence: 0,
            time: 0,
            sent: Instant::now(),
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
            let silence = now.saturating_duration_since(self.sent).as_millis() as u32;
            self.source = Some(source);
            self.first = self.sequence + 1;
            self.sequence_offset = self.first.wrapping_sub(theirs);
            self.time_offset = self
                .time
                .wrapping_add(silence.max(20).wrapping_mul(CLOCK_KHZ))
                .wrapping_sub(time);
        }
        let sequence = theirs.wrapping_add(self.sequence_offset);
        let time = time.wrapping_add(self.time_offset);
        // Sent before the source got this slot, but late. Its number is taken.
        // As they wrap around, such numbers may also be huge.
        if sequence < self.first || sequence > u64::MAX / 2 {
            return None;
        }
        if sequence > self.sequence {
            (self.sequence, self.time, self.sent) = (sequence, time, now);
        }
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
