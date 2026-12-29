//! Real connections over loopback, with frames that only say what they are.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::thread::sleep;
use std::time::{Duration, Instant};

use beamspeak_relay::{PLACES, PlayerId, SLOTS, Size, Video, VideoId};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind, Mid};
use str0m::net::{Protocol, Receive, TcpType};
use str0m::rtp::RtpWrite;
use str0m::{Candidate, Event, Input, Output, Rtc};

/// A frame every 20 ms makes 2.2 Mbit/s in full, and 0.2 Mbit/s small.
const STEP: Duration = Duration::from_millis(20);
const PACKETS: [u8; 2] = [1, 5];
const BYTES: [usize; 2] = [500, 1100];
const HEADER: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Piece {
    video: VideoId,
    size: Size,
    /// Tells connections of the same sharer apart.
    epoch: u32,
    frame: u32,
    index: u8,
    is_key: bool,
}

impl Piece {
    fn write(self) -> Vec<u8> {
        let size = self.size as usize;
        let first = u8::from(self.index == 0) << 3;
        let last = u8::from(self.index + 1 == PACKETS[size]) << 2;
        let depends = u8::from(!self.is_key) << 6;
        let mut data = vec![first | last | depends, size as u8, self.index];
        for number in [self.video, self.epoch, self.frame] {
            data.extend(number.to_be_bytes());
        }
        data.resize(BYTES[size].max(HEADER), 0);
        data
    }

    fn read(data: &[u8]) -> Self {
        let number = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        Self {
            video: number(3),
            size: [Size::Small, Size::Full][usize::from(data[1])],
            epoch: number(7),
            frame: number(11),
            index: data[2],
            is_key: data[0] & 0x40 == 0,
        }
    }
}

struct Shared {
    place: usize,
    video: VideoId,
    frame: u32,
    needs_key_frame: [bool; 2],
}

struct Client {
    id: PlayerId,
    rtc: Rtc,
    socket: UdpSocket,
    /// Used instead of the socket, with what has arrived of the next packets.
    stream: Option<(TcpStream, Vec<u8>)>,
    address: SocketAddr,
    epoch: u32,
    due: Instant,
    /// Full, small and sound of each place.
    tracks: Vec<Mid>,
    slots: Vec<Mid>,
    shares: Vec<Shared>,
    key_frames: usize,
    /// Loses one of so many packets, in both directions.
    loss: Option<u32>,
    dice: u32,
    /// How many small packets with sound to send per frame.
    sounds: u32,
    /// In bits per second, with what waits to get through.
    limit: Option<u64>,
    waiting: VecDeque<(Instant, Vec<u8>, SocketAddr)>,
    seen: Vec<(Mid, u64, Piece)>,
    heard: Vec<VideoId>,
}

impl Client {
    fn join(relay: &Video, id: PlayerId, epoch: u32, tcp: bool) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut address = socket.local_addr().unwrap();
        let mut candidate = Candidate::host(address, "udp").unwrap();
        let mut stream = None;
        if tcp {
            let connection = TcpStream::connect(relay.entrance().address).unwrap();
            connection.set_nonblocking(true).unwrap();
            address = connection.local_addr().unwrap();
            let builder = Candidate::builder().tcp().host(address);
            candidate = builder.tcptype(TcpType::Active).build().unwrap();
            stream = Some((connection, Vec::new()));
        }
        let mut rtc = Rtc::builder()
            .set_rtp_mode(true)
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp9(true)
            .build(Instant::now());
        rtc.add_local_candidate(candidate);
        let mut sdp = rtc.sdp_api();
        let mut add = |kind, direction| sdp.add_media(kind, direction, None, None, None);
        let kinds = [MediaKind::Video, MediaKind::Video, MediaKind::Audio];
        let tracks = (0..PLACES)
            .flat_map(|_| kinds)
            .map(|it| add(it, Direction::SendOnly))
            .collect();
        let slots = (0..SLOTS).map(|_| {
            let video = add(MediaKind::Video, Direction::RecvOnly);
            add(MediaKind::Audio, Direction::RecvOnly);
            video
        });
        let slots = slots.collect();
        let (offer, pending) = sdp.apply().unwrap();
        let answer = relay.join(id, &offer.to_sdp_string()).unwrap();
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        rtc.sdp_api().accept_answer(pending, answer).unwrap();
        Self {
            id,
            rtc,
            socket,
            stream,
            address,
            epoch,
            due: Instant::now(),
            tracks,
            slots,
            shares: Vec::new(),
            key_frames: 0,
            loss: None,
            dice: id,
            sounds: 1,
            limit: None,
            waiting: VecDeque::new(),
            seen: Vec::new(),
            heard: Vec::new(),
        }
    }

    fn share(&mut self, place: usize, video: VideoId) {
        self.shares.push(Shared {
            place,
            video,
            frame: 0,
            needs_key_frame: [true; 2],
        });
    }

    /// Sends the next frame of everything, in both sizes and with sound.
    fn film(&mut self) {
        if !self.rtc.is_connected() {
            return;
        }
        for share in &mut self.shares {
            let mut packets = Vec::new();
            for (size, track) in [(Size::Small, 1), (Size::Full, 0)] {
                let is_key = std::mem::take(&mut share.needs_key_frame[size as usize]);
                self.key_frames += usize::from(is_key);
                for index in 0..PACKETS[size as usize] {
                    let piece = Piece {
                        video: share.video,
                        size,
                        epoch: self.epoch,
                        frame: share.frame,
                        index,
                        is_key,
                    };
                    let number = share.frame * u32::from(PACKETS[size as usize]);
                    let ends = index + 1 == PACKETS[size as usize];
                    let number = number + u32::from(index);
                    packets.push((track, number, 1800, ends, piece.write()));
                }
            }
            for index in 0..self.sounds {
                let number = share.frame * self.sounds + index;
                packets.push((2, number, 960, false, vec![0; 80]));
            }
            for (track, number, clock, ends, data) in packets {
                let mid = self.tracks[share.place * 3 + track];
                let pt = self.rtc.media(mid).unwrap().remote_pts()[0];
                let time = share.frame * clock;
                let write = RtpWrite::new(pt, u64::from(number).into(), time, Instant::now(), data)
                    .marker(ends)
                    .nackable(track != 2);
                let mut api = self.rtc.direct_api();
                api.stream_tx_by_mid(mid, None).unwrap().write_rtp(write);
            }
            share.frame += 1;
        }
    }

    fn loses(&mut self, packet: &[u8]) -> bool {
        self.dice = self
            .dice
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let is_media = (128..192).contains(&packet[0]);
        let loss = self.loss.filter(|_| is_media);
        loss.is_some_and(|it| (self.dice >> 16).is_multiple_of(it))
    }

    /// Takes in what has arrived and sends what is waiting.
    fn run(&mut self) {
        self.drain();
        let now = Instant::now();
        for (packet, source) in self.arrived() {
            if self.loses(&packet) {
                continue;
            }
            let mut at = now;
            if let Some(limit) = self.limit {
                let last = self.waiting.back().map_or(now, |it| it.0.max(now));
                at = last + Duration::from_secs_f64(packet.len() as f64 * 8.0 / limit as f64);
                // As much as routers usually hold back.
                if at - now > Duration::from_millis(300) {
                    continue;
                }
            }
            self.waiting.push_back((at, packet, source));
        }
        while let Some((_, packet, source)) = self.waiting.pop_front_if(|it| it.0 <= now) {
            let proto = match self.stream {
                Some(_) => Protocol::Tcp,
                None => Protocol::Udp,
            };
            let receive = Receive {
                proto,
                source,
                destination: self.address,
                contents: packet[..].try_into().unwrap(),
            };
            let input = Input::Receive(Instant::now(), receive);
            self.rtc.handle_input(input).unwrap();
            self.drain();
        }
        if self.due <= Instant::now() {
            let input = Input::Timeout(Instant::now());
            self.rtc.handle_input(input).unwrap();
            self.drain();
        }
    }

    fn arrived(&mut self) -> Vec<(Vec<u8>, SocketAddr)> {
        let mut packets = Vec::new();
        if let Some((stream, waiting)) = &mut self.stream {
            let source = stream.peer_addr().unwrap();
            // Ends with an error, as there is no more for now.
            let _ = stream.read_to_end(waiting);
            while let Some((length, rest)) = waiting.split_first_chunk::<2>()
                && let Some(packet) = rest.get(..u16::from_be_bytes(*length).into())
            {
                packets.push((packet.to_vec(), source));
                waiting.drain(..2 + packets.last().unwrap().0.len());
            }
            return packets;
        }
        let mut buffer = [0; 2000];
        loop {
            match self.socket.recv_from(&mut buffer) {
                Ok((length, source)) => packets.push((buffer[..length].to_vec(), source)),
                Err(err) if err.kind() == ErrorKind::WouldBlock => return packets,
                Err(_) => {}
            }
        }
    }

    fn drain(&mut self) {
        while self.rtc.is_alive() {
            match self.rtc.poll_output().unwrap() {
                Output::Timeout(due) => {
                    self.due = due;
                    return;
                }
                Output::Transmit(packet) => {
                    if self.loses(&packet.contents) {
                        continue;
                    }
                    if let Some((stream, _)) = &mut self.stream {
                        let length = packet.contents.len() as u16;
                        let framed = [&length.to_be_bytes(), &packet.contents[..]].concat();
                        stream.write_all(&framed).unwrap();
                    } else {
                        let _ = self.socket.send_to(&packet.contents, packet.destination);
                    }
                }
                Output::Event(Event::KeyframeRequest(request)) => {
                    let track = self.tracks.iter().position(|it| *it == request.mid);
                    let track = track.unwrap();
                    let mut shares = self.shares.iter_mut();
                    if let Some(share) = shares.find(|it| it.place == track / 3) {
                        share.needs_key_frame[1 - track % 3] = true;
                    }
                }
                Output::Event(Event::RtpPacket(packet)) => {
                    assert_eq!(packet.header.csrc_count, 1);
                    let video = packet.header.csrc[0];
                    let mut api = self.rtc.direct_api();
                    let mid = api.stream_rx(&packet.header.ssrc).unwrap().mid();
                    if self.slots.contains(&mid) {
                        let piece = Piece::read(&packet.payload);
                        assert_eq!(piece.video, video);
                        let ends = piece.index + 1 == PACKETS[piece.size as usize];
                        assert_eq!(packet.header.marker, ends);
                        self.seen.push((mid, *packet.seq_no, piece));
                    } else {
                        self.heard.push(video);
                    }
                }
                Output::Event(_) => {}
            }
        }
    }

    /// What this client has seen since the last call, one after the other in
    /// each slot. Fails if any of it could not have been decoded.
    fn watched(&mut self) -> Vec<(VideoId, Size)> {
        let mut watched = Vec::new();
        for slot in &self.slots {
            let seen = self.seen.iter().filter(|it| it.0 == *slot);
            let mut seen: Vec<_> = seen.map(|it| (it.1, it.2)).collect();
            seen.sort_unstable_by_key(|it| it.0);
            let mut before: Option<(u64, Piece)> = None;
            for (sequence, piece) in seen {
                let source = |it: Piece| (it.video, it.size, it.epoch);
                if let Some((last, _)) = before {
                    assert_eq!(sequence, last + 1, "nothing is missing");
                }
                let follows = before.filter(|it| source(it.1) == source(piece));
                if let Some((_, last)) = follows {
                    let (frame, index) = match last.index + 1 {
                        next if next == PACKETS[piece.size as usize] => (last.frame + 1, 0),
                        next => (last.frame, next),
                    };
                    assert_eq!((piece.frame, piece.index), (frame, index));
                } else {
                    assert!(piece.is_key && piece.index == 0, "began with {piece:?}");
                    watched.push((piece.video, piece.size));
                }
                before = Some((sequence, piece));
            }
        }
        self.seen.clear();
        watched
    }

    /// What arrived in the last call of `play`, whatever came before.
    fn sees(&self) -> Vec<(VideoId, Size)> {
        let mut sees = Vec::new();
        for (_, _, piece) in &self.seen {
            if !sees.contains(&(piece.video, piece.size)) {
                sees.push((piece.video, piece.size));
            }
        }
        sees
    }
}

struct World {
    relay: Video,
    clients: Vec<Client>,
}

impl World {
    /// So many people, numbered from 1.
    fn new(people: u32) -> Self {
        let relay = Video::start("127.0.0.1:0".parse().unwrap()).unwrap();
        let clients = (1..=people).map(|id| Client::join(&relay, id, 0, false));
        let clients = clients.collect();
        let mut world = Self { relay, clients };
        world.play(1.0);
        assert!(world.clients.iter().all(|it| it.rtc.is_connected()));
        world
    }

    fn client(&mut self, id: PlayerId) -> &mut Client {
        self.clients.iter_mut().find(|it| it.id == id).unwrap()
    }

    fn share(&mut self, id: PlayerId, place: usize, video: VideoId) {
        self.relay.share(id, place, video);
        self.client(id).share(place, video);
    }

    /// Lets everyone send and receive for so many seconds.
    fn play(&mut self, seconds: f32) {
        let start = Instant::now();
        let mut next = start;
        while start.elapsed().as_secs_f32() < seconds {
            if next <= Instant::now() {
                next += STEP;
                self.clients.iter_mut().for_each(Client::film);
            }
            self.clients.iter_mut().for_each(Client::run);
            sleep(Duration::from_millis(1));
        }
    }

    /// Plays until someone sees only this, and forgets what came before.
    fn until(&mut self, id: PlayerId, wanted: &[(VideoId, Size)], seconds: u32) {
        for _ in 0..seconds * 2 {
            self.client(id).seen.clear();
            self.play(0.5);
            if self.client(id).sees() == wanted {
                return;
            }
        }
        panic!("{id} still sees {:?}", self.client(id).sees());
    }
}

#[test]
fn only_watchers_see_and_hear() {
    let mut world = World::new(4);
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Full));
    world.relay.watch(3, 100, Some(Size::Small));
    world.play(3.0);
    assert_eq!(world.client(2).watched(), [(100, Size::Full)]);
    assert!(world.client(2).heard.len() > 100);
    assert_eq!(world.client(3).watched(), [(100, Size::Small)]);
    assert!(world.client(3).heard.is_empty());
    assert!(world.client(4).seen.is_empty());
    assert!(world.client(1).seen.is_empty());

    world.relay.watch(2, 100, None);
    world.relay.stop(100);
    world.play(0.2);
    world.client(2).seen.clear();
    world.client(3).seen.clear();
    world.play(0.5);
    assert!(world.client(2).seen.is_empty());
    assert!(world.client(3).seen.is_empty());
}

#[test]
fn nobody_can_flood_viewers_with_sound() {
    let mut world = World::new(2);
    world.client(1).sounds = 40;
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Full));
    world.play(3.0);
    let heard = world.client(2).heard.len();
    assert!((100..=4 * 250).contains(&heard), "{heard}");
}

#[test]
fn changes_begin_with_key_frames() {
    let mut world = World::new(3);
    world.share(1, 0, 100);
    world.share(1, 1, 101);
    world.share(2, 0, 200);
    world.play(0.5);
    // Everyone else has long begun.
    world.relay.watch(3, 100, Some(Size::Small));
    world.play(1.5);
    world.relay.watch(3, 100, Some(Size::Full));
    world.play(2.0);
    world.relay.watch(3, 100, None);
    world.relay.watch(3, 200, Some(Size::Small));
    world.play(1.5);
    world.relay.watch(3, 101, Some(Size::Small));
    world.play(1.5);
    let watched = world.client(3).watched();
    let small = |video| (video, Size::Small);
    assert_eq!(
        watched,
        [small(100), (100, Size::Full), small(200), small(101)]
    );
    let key_frames = world.client(1).key_frames;
    assert!(key_frames <= 8, "{key_frames} key frames");
}

#[test]
fn sharers_can_reconnect() {
    let mut world = World::new(2);
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Small));
    world.play(1.0);
    world.clients.remove(0);
    let mut client = Client::join(&world.relay, 1, 1, false);
    client.share(0, 100);
    world.clients.push(client);
    world.play(2.0);
    let small = (100, Size::Small);
    assert_eq!(world.client(2).watched(), [small, small]);

    world.relay.leave(1);
    world.play(0.2);
    world.client(2).seen.clear();
    world.play(0.5);
    assert!(world.client(2).seen.is_empty());
}

#[test]
fn lost_packets_come_again() {
    let mut world = World::new(2);
    world.clients.iter_mut().for_each(|it| it.loss = Some(50));
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Small));
    world.play(4.0);
    world.clients.iter_mut().for_each(|it| it.loss = None);
    world.play(0.5);
    let seen = world.client(2).seen.len();
    assert!(seen > 150, "only {seen}");
    assert_eq!(world.client(2).watched(), [(100, Size::Small)]);
}

#[test]
fn everyone_gets_what_their_connection_takes() {
    let mut world = World::new(3);
    world.client(2).limit = Some(900_000);
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Full));
    world.relay.watch(3, 100, Some(Size::Full));
    world.until(2, &[(100, Size::Small)], 15);
    world.client(3).seen.clear();
    world.play(3.0);
    assert_eq!(world.client(2).sees(), [(100, Size::Small)]);
    assert_eq!(world.client(3).sees(), [(100, Size::Full)]);

    world.client(2).limit = None;
    world.until(2, &[(100, Size::Full)], 30);
}

#[test]
fn videos_flow_without_udp() {
    let mut world = World::new(1);
    assert!(world.relay.entrance().tcp);
    let client = Client::join(&world.relay, 2, 0, true);
    world.clients.push(client);
    world.play(1.0);
    world.share(1, 0, 100);
    world.relay.watch(2, 100, Some(Size::Full));
    world.play(3.0);
    assert_eq!(world.client(2).watched(), [(100, Size::Full)]);
}

#[test]
fn bad_offers_are_refused() {
    let world = World::new(0);
    assert!(world.relay.join(1, "nonsense").is_err());
}
