//! Passes on what people share: screens, windows and cameras, with their
//! sound. On a port and a thread of its own, so that voice never waits for it.
//!
//! A client offers [`PLACES`] things to share, each as a full video, a small
//! one and sound, and then up to [`SLOTS`] videos to receive, each with sound.
//! Whatever it receives names its share as the only CSRC.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use str0m::bwe::{Bitrate, BweKind};
use str0m::crypto::{CryptoProvider, from_feature_flags};
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::rtp::{Extension, RtpPacket, RtpWrite, Ssrc};
use str0m::{Event, IceConnectionState, Input, Output, Rtc};
use tokio::sync::mpsc;
use tokio::time::sleep_until;

use crate::crowd::PlayerId;
use crate::numbers::Numbers;
use crate::port::{Arrivals, Entrance, Port, Room};
use crate::wire::{self, Wire};
use crate::worker;

/// How many things one person can share at a time.
pub const PLACES: usize = 2;
/// How many shares one person can watch at a time.
pub const SLOTS: usize = 4;
/// Of each place, in the order of the offer: full, small, sound.
const TRACKS: usize = 3;

/// Connections measure their bandwidth with packets sent at exact times. Serving
/// them late makes every connection look slow.
const SOONEST: Duration = Duration::from_millis(1);
const LATEST: Duration = Duration::from_millis(5);
/// How often to decide who gets which size.
const REVIEW_EVERY: Duration = Duration::from_millis(200);
const BATCH: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Key frames are large, so all who need one share it.
const KEY_FRAME_EVERY: Duration = Duration::from_secs(1);
/// How much longer than the other size one may be silent. Nothing at all comes
/// from a screen on which nothing moves.
const SILENCE: Duration = Duration::from_secs(2);
/// How long to stay with the small size when the full one was too much.
const CAUTION: Duration = Duration::from_secs(5);
/// What to expect of a connection at first, in bits per second.
const START: u64 = 2_000_000;
/// What videos need at least, small and full, even if nothing moves now.
const LEAST: [u64; 2] = [100_000, 600_000];
/// What to look for in a connection for each full video.
const FULL: u64 = 3_000_000;
/// From one person, in bytes per second. Two full videos stay well below.
const MAX_RATE: usize = 1_500_000;
const MAX_PAYLOAD: usize = 1400;
/// What each packet takes on the way besides its payload.
const OVERHEAD: usize = 60;
/// Small packets count as this much, as each costs time for every viewer.
const LEAST_PACKET: usize = 400;

/// Names something that is shared.
pub type VideoId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Full,
}

/// Runs until dropped.
pub struct Video {
    work: mpsc::UnboundedSender<Work>,
    entrance: Entrance,
    crypto: Arc<CryptoProvider>,
}

enum Work {
    Join(PlayerId, Box<Rtc>),
    Leave(PlayerId),
    Share(PlayerId, usize, VideoId),
    Stop(VideoId),
    Watch(PlayerId, VideoId, Option<Size>),
}

impl Video {
    /// `address` is where clients reach this machine, as for voice. Port 0
    /// lets the system choose.
    pub fn start(address: SocketAddr) -> Result<Self> {
        let port = Port::bind(address)
            .with_context(|| format!("cannot use UDP port {}", address.port()))?;
        let entrance = port.entrance;
        let (sender, work) = mpsc::unbounded_channel();
        thread::Builder::new()
            .name("video".into())
            .spawn(move || run(port, work))?;
        Ok(Self {
            work: sender,
            entrance,
            crypto: Arc::new(from_feature_flags()),
        })
    }

    pub fn entrance(&self) -> Entrance {
        self.entrance
    }

    /// Connects someone, replacing their previous connection. Takes their
    /// client's SDP offer and returns the answer. Call this only for people
    /// who may be here.
    pub fn join(&self, id: PlayerId, offer: &str) -> Result<String> {
        // Not the direction of cameras, so that senders turn their pictures.
        let config = Rtc::builder()
            .set_crypto_provider(Arc::clone(&self.crypto))
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp9(true)
            .clear_extension_map()
            .set_extension(2, Extension::AbsoluteSendTime)
            .set_extension(3, Extension::TransportSequenceNumber)
            .set_extension(4, Extension::RtpMid)
            .enable_bwe(Some(Bitrate::bps(START)));
        let (rtc, answer) = wire::answer(config, self.entrance, offer)?;
        self.tell(Work::Join(id, rtc));
        Ok(answer)
    }

    /// Disconnects someone, and ends what they share and watch.
    pub fn leave(&self, id: PlayerId) {
        self.tell(Work::Leave(id));
    }

    /// Someone shares what they send from this place of their offer.
    pub fn share(&self, id: PlayerId, place: usize, video: VideoId) {
        self.tell(Work::Share(id, place, video));
    }

    pub fn stop(&self, video: VideoId) {
        self.tell(Work::Stop(video));
    }

    /// Without a size, they stop watching. Small ones have no sound.
    pub fn watch(&self, id: PlayerId, video: VideoId, size: Option<Size>) {
        self.tell(Work::Watch(id, video, size));
    }

    fn tell(&self, work: Work) {
        // Fails only if the thread is gone, and then everything has ended.
        let _ = self.work.send(work);
    }
}

fn run(port: Port, work: mpsc::UnboundedReceiver<Work>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (wire, arrivals) = Wire::open(port, Room::VIDEO).expect("nonblocking sockets");
        let stage = Stage {
            wire,
            players: HashMap::new(),
            shares: HashMap::new(),
            arrived: VecDeque::new(),
            touched: Vec::new(),
            reviewed: None,
        };
        stage.run(work, arrivals).await;
    });
}

struct Stage {
    wire: Wire,
    players: HashMap<PlayerId, Player>,
    shares: HashMap<VideoId, Share>,
    /// Packets to pass on, with their senders.
    arrived: VecDeque<(PlayerId, RtpPacket)>,
    /// Whose connections have something to do.
    touched: Vec<PlayerId>,
    /// When sizes were last decided. `None` if something has changed.
    reviewed: Option<Instant>,
}

struct Share {
    sharer: PlayerId,
    place: usize,
    /// By [`Size`].
    streams: [Stream; 2],
    watchers: BTreeMap<PlayerId, Size>,
}

/// One size of a video, as its sharer sends it.
#[derive(Default)]
struct Stream {
    last: Option<Instant>,
    /// When the current second began, and the bytes since then.
    second: Option<(Instant, u64)>,
    /// In bits per second.
    rate: u64,
    needs_key_frame: bool,
    asked: Option<Instant>,
}

struct Player {
    name: String,
    rtc: Rtc,
    joined: Instant,
    /// When the connection next needs attention.
    due: Instant,
    /// What they can share, in the order of the offer.
    tracks: Vec<Mid>,
    slots: Vec<Slot>,
    /// What their connection can take, in bits per second.
    estimate: u64,
    /// When something was last too much for it.
    overloaded: Option<Instant>,
    /// When this second began, and the bytes they sent since then.
    second: (Instant, usize),
    /// The same for packets with sound.
    sounds: (Instant, u32),
}

/// One of the videos that a client receives.
struct Slot {
    video: Track,
    sound: Option<Track>,
    shows: Option<VideoId>,
    /// The size to change to with its next key frame.
    size: Option<Size>,
}

struct Track {
    mid: Mid,
    numbers: Numbers,
    source: Option<Source>,
}

/// Packets numbered without gaps. Sound has no size.
type Source = (VideoId, Option<Size>, Ssrc);

impl Stage {
    async fn run(mut self, mut work: mpsc::UnboundedReceiver<Work>, mut arrivals: Arrivals) {
        let mut ticked = Instant::now();
        loop {
            let due = self.players.values().map(|it| it.due).min();
            let next = due.map_or(ticked + LATEST, |it| {
                it.clamp(ticked + SOONEST, ticked + LATEST)
            });
            tokio::select! {
                () = sleep_until(next.into()) => {
                    ticked = Instant::now();
                    self.tick();
                }
                () = self.wire.readable() => self.receive(),
                Some((address, packet)) = arrivals.recv() => {
                    let from = crate::Peer { address, tcp: true };
                    self.take(&packet, from);
                }
                work = work.recv() => match work {
                    Some(work) => self.obey(work),
                    None => return,
                }
            }
            self.settle();
        }
    }

    fn obey(&mut self, work: Work) {
        self.reviewed = None;
        match work {
            Work::Join(id, rtc) => {
                let player = Player::new(*rtc);
                self.wire.add(&player.name, id);
                self.players.insert(id, player);
                self.touched.push(id);
            }
            Work::Leave(id) => {
                self.players.remove(&id);
                self.shares.retain(|_, share| share.sharer != id);
                for share in self.shares.values_mut() {
                    share.watchers.remove(&id);
                }
            }
            Work::Share(sharer, place, video) => {
                self.shares
                    .retain(|_, it| (it.sharer, it.place) != (sharer, place));
                let share = Share {
                    sharer,
                    place,
                    streams: Default::default(),
                    watchers: BTreeMap::new(),
                };
                self.shares.insert(video, share);
            }
            Work::Stop(video) => drop(self.shares.remove(&video)),
            Work::Watch(id, video, size) => {
                if let Some(share) = self.shares.get_mut(&video) {
                    match size {
                        Some(size) => share.watchers.insert(id, size),
                        None => share.watchers.remove(&id),
                    };
                }
            }
        }
    }

    fn receive(&mut self) {
        let mut buffer = [0; 2000];
        for _ in 0..BATCH {
            match self.wire.receive(&mut buffer) {
                Ok((length, from)) => self.take(&buffer[..length], from),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return,
                // Someone's port has closed, which their timeout deals with.
                Err(_) => {}
            }
        }
    }

    fn take(&mut self, packet: &[u8], from: crate::Peer) {
        let players = &mut self.players;
        if let Some(id) = self.wire.deliver(packet, from, players, |it| &mut it.rtc) {
            // Right away, as it holds only one packet.
            self.drain(id);
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let due = self.players.iter().filter(|(_, it)| it.due <= now);
        for id in due.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.catch_up(id, now);
        }
        self.players.retain(|_, player| {
            let late = !player.rtc.is_connected() && player.joined.elapsed() > CONNECT_TIMEOUT;
            player.rtc.is_alive() && !late
        });
        self.wire.keep(&self.players, |it| &it.name);
        let is_due = |it: Instant| now.saturating_duration_since(it) >= REVIEW_EVERY;
        if self.reviewed.is_none_or(is_due) {
            self.reviewed = Some(now);
            self.review(now);
        }
        self.ask_for_key_frames(now);
    }

    /// Does whatever was due until now, one after the other. Timers are too
    /// coarse to wake up for each of the small packets that measure bandwidth.
    fn catch_up(&mut self, id: PlayerId, now: Instant) {
        let mut at = now - LATEST;
        while let Some(player) = self.players.get_mut(&id)
            && player.due <= now
            && at < now
        {
            // If it asks for a time that has been, only the present helps.
            at = if player.due > at { player.due } else { now };
            if player.rtc.handle_input(Input::Timeout(at)).is_err() {
                player.rtc.disconnect();
            }
            self.drain(id);
        }
    }

    /// Works until nobody has anything left to do.
    fn settle(&mut self) {
        loop {
            while let Some(id) = self.touched.pop() {
                self.drain(id);
            }
            let Some((id, packet)) = self.arrived.pop_front() else {
                return;
            };
            self.pass_on(id, &packet);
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
                Ok(Output::Transmit(packet)) => self.wire.send(&packet),
                Ok(Output::Event(Event::RtpPacket(packet))) => {
                    if player.may_send(&packet) {
                        self.arrived.push_back((id, packet));
                    }
                }
                Ok(Output::Event(Event::KeyframeRequest(request))) => {
                    let mut slots = player.slots.iter();
                    let slot = slots.find(|it| it.video.mid == request.mid);
                    if let Some((video, Some(size), _)) = slot.and_then(|it| it.video.source)
                        && let Some(share) = self.shares.get_mut(&video)
                    {
                        share.streams[size as usize].needs_key_frame = true;
                    }
                }
                Ok(Output::Event(event)) => player.handle(&event),
                Err(_) => player.rtc.disconnect(),
            }
        }
    }

    fn pass_on(&mut self, sharer: PlayerId, packet: &RtpPacket) {
        let Some(player) = self.players.get_mut(&sharer) else {
            return;
        };
        let mut api = player.rtc.direct_api();
        let mid = api.stream_rx(&packet.header.ssrc).map(|it| it.mid());
        let Some(track) = player.tracks.iter().position(|it| Some(*it) == mid) else {
            return;
        };
        let mut shares = self.shares.iter_mut();
        let share = shares.find(|(_, it)| (it.sharer, it.place) == (sharer, track / TRACKS));
        let Some((&video, share)) = share else {
            return;
        };
        let size = match track % TRACKS {
            0 => Some(Size::Full),
            1 => Some(Size::Small),
            _ => None,
        };
        if size.is_none() && !player.may_sound(packet) {
            return;
        }
        if let Some(size) = size {
            let stream = &mut share.streams[size as usize];
            if stream.last.is_none() {
                self.reviewed = None;
            }
            stream.count(packet);
        }
        let source = (video, size, packet.header.ssrc);
        for (id, wanted) in &share.watchers {
            if (size.is_some() || *wanted == Size::Full)
                && let Some(player) = self.players.get_mut(id)
                && player.show(source, packet)
            {
                self.touched.push(*id);
            }
        }
    }

    /// Decides who gets which size of what they watch.
    fn review(&mut self, now: Instant) {
        let mut watched: HashMap<PlayerId, Vec<(VideoId, Size)>> = HashMap::new();
        for (video, share) in &self.shares {
            for (id, size) in &share.watchers {
                watched.entry(*id).or_default().push((*video, *size));
            }
        }
        for (id, player) in &mut self.players {
            let mut videos = watched.remove(id).unwrap_or_default();
            videos.sort_unstable_by_key(|it| it.0);
            videos.truncate(player.slots.len());
            player.turn_to(&videos);
            let wishes = videos.iter().map(|(video, wanted)| Wish {
                wanted: *wanted,
                rates: rates(&self.shares[video].streams),
                size: player.slot(*video).and_then(|it| it.size),
            });
            let wishes: Vec<_> = wishes.collect();
            let is_calm = |it: Instant| now.saturating_duration_since(it) >= CAUTION;
            let may_grow = player.overloaded.is_none_or(is_calm);
            let sizes = choose(&wishes, player.estimate, may_grow);
            let mut desired = 0;
            for (((video, _), wish), size) in videos.iter().zip(&wishes).zip(sizes) {
                let was_full = wish.size == Some(Size::Full);
                if wish.wanted == Size::Full && was_full && size != Some(Size::Full) {
                    player.overloaded = Some(now);
                }
                desired += match wish.wanted {
                    Size::Full => wish.rate(Size::Full).max(FULL),
                    Size::Small => wish.rate(Size::Small),
                };
                let Some(slot) = player.slots.iter_mut().find(|it| it.shows == Some(*video)) else {
                    continue;
                };
                slot.size = size;
                match size {
                    None => slot.video.source = None,
                    Some(size) if !slot.video.has((*video, size)) => {
                        let share = self.shares.get_mut(video);
                        let streams = share.map(|it| &mut it.streams);
                        streams.into_iter().for_each(|it| {
                            it[size as usize].needs_key_frame = true;
                        });
                    }
                    Some(_) => {}
                }
            }
            // Always looks for room for one in full, so that it is known when
            // they want it. Without a minimum, as padding would keep the
            // connection too busy for the packets that measure it.
            let desired = Bitrate::bps(desired.max(FULL) * 5 / 4);
            player.rtc.bwe().set_bitrate(Bitrate::ZERO, desired);
            self.touched.push(*id);
        }
    }

    fn ask_for_key_frames(&mut self, now: Instant) {
        for share in self.shares.values_mut() {
            let Some(player) = self.players.get_mut(&share.sharer) else {
                continue;
            };
            for (size, track) in [(Size::Full, 0), (Size::Small, 1)] {
                let stream = &mut share.streams[size as usize];
                let is_due = |it: Instant| now.saturating_duration_since(it) >= KEY_FRAME_EVERY;
                if !stream.needs_key_frame || !stream.asked.is_none_or(is_due) {
                    continue;
                }
                let mut api = player.rtc.direct_api();
                let mid = player.tracks.get(share.place * TRACKS + track);
                // There is none before their first packet, which begins with a
                // key frame anyway.
                if let Some(incoming) = mid.and_then(|mid| api.stream_rx_by_mid(*mid, None)) {
                    incoming.request_keyframe(KeyframeRequestKind::Pli);
                    stream.asked = Some(now);
                    stream.needs_key_frame = false;
                    self.touched.push(share.sharer);
                }
            }
        }
    }
}

/// Whether this begins a frame that needs no other. Only the video itself is
/// encrypted, not this description in front of it.
fn begins_key_frame(packet: &RtpPacket) -> bool {
    const DEPENDS: u8 = 0x40;
    const BEGINS: u8 = 0x08;
    let first = packet.payload.first();
    first.is_some_and(|it| it & (DEPENDS | BEGINS) == BEGINS)
}

impl Stream {
    fn count(&mut self, packet: &RtpPacket) {
        let now = packet.timestamp;
        self.last = Some(now);
        let (began, bytes) = self.second.get_or_insert((now, 0));
        *bytes += (packet.payload.len() + OVERHEAD) as u64;
        let elapsed = now.saturating_duration_since(*began);
        if elapsed >= Duration::from_secs(1) {
            let rate = *bytes * 8000 / elapsed.as_millis() as u64;
            // Falls slowly, as whatever moved may move again.
            self.rate = rate.max(self.rate * 4 / 5);
            self.second = None;
        }
        if begins_key_frame(packet) {
            self.needs_key_frame = false;
        }
    }
}

/// What each size takes now, or `None` if its sharer does not send it.
fn rates(streams: &[Stream; 2]) -> [Option<u64>; 2] {
    let [small, full] = streams;
    if small.last.is_none() && full.last.is_none() {
        return LEAST.map(Some);
    }
    let rate = |it: &Stream, other: &Stream, least: u64| {
        let behind = other
            .last
            .map(|other| other.saturating_duration_since(it.last?).into());
        let is_silent =
            it.last.is_none() || behind.flatten().is_some_and(|it: Duration| it > SILENCE);
        (!is_silent).then_some(it.rate.max(least))
    };
    [rate(small, full, LEAST[0]), rate(full, small, LEAST[1])]
}

/// What someone wants to watch.
struct Wish {
    wanted: Size,
    rates: [Option<u64>; 2],
    /// What they get so far.
    size: Option<Size>,
}

impl Wish {
    fn rate(&self, size: Size) -> u64 {
        self.rates[size as usize].unwrap_or_default()
    }
}

/// Makes the best of a connection: first everything small, then as much as
/// possible in full. What does not even fit small has to wait, but never all.
fn choose(wishes: &[Wish], estimate: u64, may_grow: bool) -> Vec<Option<Size>> {
    let mut left = estimate;
    let mut sizes = Vec::new();
    for (index, wish) in wishes.iter().enumerate() {
        let size = match wish.rates[Size::Small as usize] {
            Some(_) => Size::Small,
            None => Size::Full,
        };
        let rate = wish.rate(size);
        let fits = index == 0 || rate <= left;
        if fits {
            left = left.saturating_sub(rate);
        }
        sizes.push(fits.then_some(size));
    }
    for (wish, size) in wishes.iter().zip(&mut sizes) {
        if wish.wanted != Size::Full || *size != Some(Size::Small) {
            continue;
        }
        let Some(full) = wish.rates[Size::Full as usize] else {
            continue;
        };
        let more = full.saturating_sub(wish.rate(Size::Small));
        let has_it = wish.size == Some(Size::Full);
        // With some to spare, or it would go back and forth. A single delay
        // lowers the estimate to 85 % of what gets through, but if there really
        // is too little room, it goes on falling.
        let fits = match has_it {
            true => more <= left + estimate / 4,
            false => may_grow && more + more / 5 <= left,
        };
        if fits {
            left = left.saturating_sub(more);
            *size = Some(Size::Full);
        }
    }
    sizes
}

impl Player {
    fn new(mut rtc: Rtc) -> Self {
        let now = Instant::now();
        Self {
            name: wire::name(&mut rtc),
            rtc,
            joined: now,
            due: now,
            tracks: Vec::new(),
            slots: Vec::new(),
            estimate: START,
            overloaded: None,
            second: (now, 0),
            sounds: (now, 0),
        }
    }

    fn may_send(&mut self, packet: &RtpPacket) -> bool {
        let (began, bytes) = &mut self.second;
        if packet.timestamp.saturating_duration_since(*began) >= Duration::from_secs(1) {
            (*began, *bytes) = (packet.timestamp, 0);
        }
        *bytes += (packet.payload.len() + OVERHEAD).max(LEAST_PACKET);
        *bytes <= MAX_RATE && (1..=MAX_PAYLOAD).contains(&packet.payload.len())
    }

    /// Sound has the limits of voice, as nothing slows it down for viewers.
    fn may_sound(&mut self, packet: &RtpPacket) -> bool {
        let (began, packets) = &mut self.sounds;
        if packet.timestamp.saturating_duration_since(*began) >= Duration::from_secs(1) {
            (*began, *packets) = (packet.timestamp, 0);
        }
        *packets += 1;
        *packets <= worker::PACKETS_PER_SECOND && packet.payload.len() <= worker::MAX_PAYLOAD
    }

    fn handle(&mut self, event: &Event) {
        match event {
            Event::MediaAdded(media) => match (media.direction, media.kind) {
                (Direction::RecvOnly, _) if self.tracks.len() < PLACES * TRACKS => {
                    self.tracks.push(media.mid);
                }
                (Direction::SendOnly, MediaKind::Video) if self.slots.len() < SLOTS => {
                    self.slots.push(Slot {
                        video: Track::new(media.mid, 90),
                        sound: None,
                        shows: None,
                        size: None,
                    });
                }
                (Direction::SendOnly, MediaKind::Audio) => {
                    if let Some(slot) = self.slots.last_mut() {
                        slot.sound.get_or_insert(Track::new(media.mid, 48));
                    }
                }
                _ => {}
            },
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                self.estimate = estimate.as_u64();
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.rtc.disconnect();
            }
            _ => {}
        }
    }

    fn slot(&self, video: VideoId) -> Option<&Slot> {
        self.slots.iter().find(|it| it.shows == Some(video))
    }

    /// Gives each of these a slot, which it then keeps.
    fn turn_to(&mut self, videos: &[(VideoId, Size)]) {
        for slot in &mut self.slots {
            if let Some(shown) = slot.shows
                && !videos.iter().any(|it| it.0 == shown)
            {
                (slot.shows, slot.size, slot.video.source) = (None, None, None);
                slot.sound.iter_mut().for_each(|it| it.source = None);
            }
        }
        for (video, _) in videos {
            if self.slot(*video).is_none()
                && let Some(free) = self.slots.iter_mut().find(|it| it.shows.is_none())
            {
                free.shows = Some(*video);
            }
        }
    }

    /// Sends a packet of something they watch, and returns whether that was
    /// right for them.
    fn show(&mut self, source: Source, packet: &RtpPacket) -> bool {
        // Before the connection stands, everything would only pile up.
        if !self.rtc.is_connected() {
            return false;
        }
        let (video, size, _) = source;
        let Some(slot) = self.slots.iter_mut().find(|it| it.shows == Some(video)) else {
            return false;
        };
        let track = match size {
            Some(_) => Some(&mut slot.video),
            None => slot.sound.as_mut(),
        };
        let Some(track) = track else {
            return false;
        };
        let (theirs, time) = (*packet.seq_no, packet.header.timestamp);
        if track.source != Some(source) {
            let may_begin = size.is_none() || size == slot.size && begins_key_frame(packet);
            if !may_begin {
                return false;
            }
            track.source = Some(source);
            track.numbers.begin(theirs, time, packet.timestamp);
        }
        let Some((sequence, time)) = track.numbers.next(theirs, time, packet.timestamp) else {
            return false;
        };
        let Some(pt) = self
            .rtc
            .media(track.mid)
            .and_then(|it| it.remote_pts().first().copied())
        else {
            return false;
        };
        let payload = Arc::clone(&packet.payload);
        let write = RtpWrite::new(pt, sequence.into(), time, packet.timestamp, payload)
            .marker(packet.header.marker)
            .nackable(size.is_some())
            .csrc(&[video]);
        let mut api = self.rtc.direct_api();
        let Some(stream) = api.stream_tx_by_mid(track.mid, None) else {
            return false;
        };
        stream.write_rtp(write);
        true
    }
}

impl Track {
    fn new(mid: Mid, clock_khz: u32) -> Self {
        Self {
            mid,
            numbers: Numbers::new(clock_khz),
            source: None,
        }
    }

    fn has(&self, (video, size): (VideoId, Size)) -> bool {
        let source = self.source.map(|(video, size, _)| (video, size));
        source == Some((video, Some(size)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_get_what_they_can_take() {
        use Size::{Full, Small};
        let wish = |wanted, size| Wish {
            wanted,
            rates: [Some(200_000), Some(2_200_000)],
            size,
        };
        let new = [wish(Full, None), wish(Full, None), wish(Small, None)];
        let plenty = choose(&new, 10_000_000, true);
        assert_eq!(plenty, [Some(Full), Some(Full), Some(Small)]);
        let some = choose(&new, 3_200_000, true);
        assert_eq!(some, [Some(Full), Some(Small), Some(Small)]);
        assert_eq!(choose(&new, 3_200_000, false), [Some(Small); 3]);
        let little = choose(&new, 450_000, true);
        assert_eq!(little, [Some(Small), Some(Small), None]);
        assert_eq!(choose(&new, 0, true), [Some(Small), None, None]);

        // Whoever has it already needs no reserve.
        assert_eq!(choose(&[wish(Full, None)], 2_300_000, true), [Some(Small)]);
        let has_it = [wish(Full, Some(Full))];
        assert_eq!(choose(&has_it, 2_300_000, false), [Some(Full)]);

        let only_full = Wish {
            rates: [None, Some(2_200_000)],
            ..wish(Small, None)
        };
        assert_eq!(choose(&[only_full], 1_000_000, true), [Some(Full)]);
        let only_small = Wish {
            rates: [Some(200_000), None],
            ..wish(Full, None)
        };
        assert_eq!(choose(&[only_small], 9_000_000, true), [Some(Small)]);
    }

    #[test]
    fn sizes_that_fall_silent_are_not_offered() {
        let start = Instant::now();
        let stream = |seconds: Option<u64>| Stream {
            last: seconds.map(|it| start + Duration::from_secs(it)),
            rate: 1_000_000,
            ..Default::default()
        };
        let offered = |small, full| {
            let rates = rates(&[stream(small), stream(full)]);
            rates.map(|it| it.is_some())
        };
        assert_eq!(offered(None, None), [true, true]);
        assert_eq!(offered(Some(1), None), [true, false]);
        assert_eq!(offered(Some(5), Some(4)), [true, true]);
        assert_eq!(offered(Some(5), Some(1)), [true, false]);
        assert_eq!(offered(Some(1), Some(5)), [false, true]);
    }
}
