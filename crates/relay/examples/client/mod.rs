//! A player's voice connection without sound. Packets carry who sent them
//! and when, so that the other end can check.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use beamspeak_media::Frames;
use beamspeak_relay::{PlayerId, Relay};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive, TcpType};
use str0m::rtp::{ExtensionValues, RtpWrite, Ssrc};
use str0m::{Candidate, Event, Input, Output, Rtc};

/// Of a packet with 20 ms of Opus at 40 kbit/s.
const PAYLOAD: usize = 100;

pub struct Client {
    pub id: PlayerId,
    rtc: Rtc,
    socket: UdpSocket,
    /// Used instead of the socket, with what has arrived of the next packets.
    stream: Option<(TcpStream, Vec<u8>)>,
    pub address: SocketAddr,
    microphone: Mid,
    due: Instant,
    sent: u64,
    start: Instant,
    frames: Option<Frames>,
}

#[allow(dead_code, reason = "not every user checks everything")]
pub struct Heard {
    /// Whom the packet itself names.
    pub speaker: PlayerId,
    /// Whom the relay named.
    pub announced: PlayerId,
    /// Which of the voices this was.
    pub slot: Ssrc,
    /// Counts up without gaps unless packets get lost.
    pub sequence: u64,
    pub delay: Duration,
}

impl Client {
    /// All clients need the same `start`, to measure delays.
    pub fn join(relay: &Relay, id: PlayerId, at: SocketAddr, slots: usize, start: Instant) -> Self {
        let socket = UdpSocket::bind(at).unwrap();
        socket.set_nonblocking(true).unwrap();
        let candidate = Candidate::host(socket.local_addr().unwrap(), "udp").unwrap();
        Self::negotiate(relay, id, socket, candidate, slots, start)
    }

    fn negotiate(
        relay: &Relay,
        id: PlayerId,
        socket: UdpSocket,
        candidate: Candidate,
        slots: usize,
        start: Instant,
    ) -> Self {
        let address = socket.local_addr().unwrap();
        let mut rtc = Rtc::builder()
            .set_rtp_mode(true)
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        rtc.add_local_candidate(candidate);
        let mut sdp = rtc.sdp_api();
        let microphone = sdp.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        for _ in 0..slots {
            sdp.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        }
        let (offer, pending) = sdp.apply().unwrap();
        let answer = relay.join(id, &offer.to_sdp_string()).unwrap();
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        rtc.sdp_api().accept_answer(pending, answer).unwrap();
        Self {
            id,
            rtc,
            socket,
            stream: None,
            address,
            microphone,
            due: Instant::now(),
            sent: 0,
            start,
            frames: None,
        }
    }

    /// Like `join` for a client that cannot use UDP.
    #[allow(dead_code, reason = "not every user tries this")]
    pub fn join_over_tcp(relay: &Relay, id: PlayerId, slots: usize, start: Instant) -> Self {
        let entrance = relay.entrances()[id as usize % relay.entrances().len()];
        assert!(entrance.tcp);
        let stream = TcpStream::connect(entrance.address).unwrap();
        let address = stream.local_addr().unwrap();
        stream.set_nonblocking(true).unwrap();
        let candidate = Candidate::builder().tcp().host(address);
        let candidate = candidate.tcptype(TcpType::Active).build().unwrap();
        // The other socket stays unused.
        let idle = UdpSocket::bind("127.0.0.1:0").unwrap();
        idle.set_nonblocking(true).unwrap();
        let mut client = Self::negotiate(relay, id, idle, candidate, slots, start);
        client.address = address;
        client.stream = Some((stream, Vec::new()));
        client
    }

    pub fn is_connected(&self) -> bool {
        self.rtc.is_alive() && self.rtc.is_connected()
    }

    #[allow(dead_code, reason = "only the load example enables encryption")]
    pub fn encrypt(&mut self, players: u32) {
        // Predictable keys for synthetic load only.
        let mut frames = Frames::new();
        for speaker in 1..=players {
            let key = speaker.to_be_bytes().repeat(8);
            if speaker == self.id {
                frames.set_sender(speaker, &key);
            } else {
                frames.set_receiver(speaker, &key);
            }
        }
        self.frames = Some(frames);
    }

    /// Sends the next 20 ms. Quiet ones are sent as well, as browsers do.
    pub fn speak(&mut self, talking: bool) {
        self.sent += 1;
        if !self.is_connected() {
            return;
        }
        let Some(pt) = self.opus() else {
            return;
        };
        let mut payload = [0; PAYLOAD];
        payload[..4].copy_from_slice(&self.id.to_be_bytes());
        let now = self.start.elapsed().as_nanos() as u64;
        payload[4..12].copy_from_slice(&now.to_be_bytes());
        let encrypted;
        let payload = if let Some(frames) = &mut self.frames {
            encrypted = frames.encrypt(&payload).expect("SFrame encryption failed");
            encrypted.as_slice()
        } else {
            &payload[..]
        };
        let level = ExtensionValues {
            audio_level: Some(if talking { -20 } else { -90 }),
            voice_activity: Some(talking),
            ..Default::default()
        };
        let time = (self.sent * 960) as u32;
        let write = RtpWrite::new(pt, self.sent.into(), time, Instant::now(), payload);
        let mut api = self.rtc.direct_api();
        if let Some(stream) = api.stream_tx_by_mid(self.microphone, None) {
            stream.write_rtp(write.ext_vals(level));
        }
    }

    fn opus(&self) -> Option<Pt> {
        let media = self.rtc.media(self.microphone)?;
        media.remote_pts().first().copied()
    }

    /// Takes in what has arrived and sends what is waiting.
    pub fn run(&mut self, mut hear: impl FnMut(Heard)) {
        self.drain(&mut hear);
        for (packet, source) in self.arrived() {
            let receive = Receive {
                proto: Protocol::Tcp,
                source,
                destination: self.address,
                contents: packet[..].try_into().unwrap(),
            };
            let input = Input::Receive(Instant::now(), receive);
            self.rtc.handle_input(input).unwrap();
            self.drain(&mut hear);
        }
        let mut buffer = [0; 2000];
        loop {
            let (length, source) = match self.socket.recv_from(&mut buffer) {
                Ok(received) => received,
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(_) => continue,
            };
            let receive = Receive {
                proto: Protocol::Udp,
                source,
                destination: self.address,
                contents: buffer[..length].try_into().unwrap(),
            };
            let input = Input::Receive(Instant::now(), receive);
            self.rtc.handle_input(input).unwrap();
            self.drain(&mut hear);
        }
        let now = Instant::now();
        if self.due <= now {
            self.rtc.handle_input(Input::Timeout(now)).unwrap();
            self.drain(&mut hear);
        }
    }

    /// Whole packets from the stream.
    fn arrived(&mut self) -> Vec<(Vec<u8>, SocketAddr)> {
        let Some((stream, waiting)) = &mut self.stream else {
            return Vec::new();
        };
        let source = stream.peer_addr().unwrap();
        // Ends with an error, as there is no more for now.
        let _ = stream.read_to_end(waiting);
        let mut packets = Vec::new();
        while let Some((length, rest)) = waiting.split_first_chunk::<2>()
            && let Some(packet) = rest.get(..u16::from_be_bytes(*length).into())
        {
            packets.push((packet.to_vec(), source));
            waiting.drain(..2 + packets.last().unwrap().0.len());
        }
        packets
    }

    fn drain(&mut self, hear: &mut impl FnMut(Heard)) {
        while self.rtc.is_alive() {
            match self.rtc.poll_output().unwrap() {
                Output::Timeout(due) => {
                    self.due = due;
                    return;
                }
                Output::Transmit(packet) if packet.proto == Protocol::Tcp => {
                    let (stream, _) = self.stream.as_mut().unwrap();
                    let length = packet.contents.len() as u16;
                    let framed = [&length.to_be_bytes(), &packet.contents[..]].concat();
                    stream.write_all(&framed).unwrap();
                }
                Output::Transmit(packet) => {
                    let _ = self.socket.send_to(&packet.contents, packet.destination);
                }
                Output::Event(Event::RtpPacket(packet)) => {
                    let announced = packet.header.csrc[0];
                    let decrypted;
                    let payload = if let Some(frames) = &mut self.frames {
                        assert_eq!(packet.header.csrc_count, 1);
                        assert_ne!(announced, 0);
                        decrypted = frames
                            .decrypt(announced, &packet.payload)
                            .expect("SFrame authentication or speaker check failed");
                        decrypted.as_slice()
                    } else {
                        &packet.payload[..]
                    };
                    let sent = Duration::from_nanos(u64::from_be_bytes(
                        payload[4..12].try_into().unwrap(),
                    ));
                    hear(Heard {
                        speaker: u32::from_be_bytes(payload[..4].try_into().unwrap()),
                        announced,
                        slot: packet.header.ssrc,
                        sequence: *packet.seq_no,
                        delay: self.start.elapsed().saturating_sub(sent),
                    });
                }
                Output::Event(_) => {}
            }
        }
    }
}
