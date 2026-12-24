//! A player's voice connection without sound. Packets carry who sent them
//! and when, so that the other end can check.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use beamspeak_relay::{PlayerId, Relay};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{ExtensionValues, RtpWrite, Ssrc};
use str0m::{Candidate, Event, Input, Output, Rtc};

/// Of a packet with 20 ms of Opus at 40 kbit/s.
const PAYLOAD: usize = 100;

pub struct Client {
    pub id: PlayerId,
    rtc: Rtc,
    socket: UdpSocket,
    pub address: SocketAddr,
    microphone: Mid,
    due: Instant,
    sent: u64,
    start: Instant,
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
        let address = socket.local_addr().unwrap();
        let mut rtc = Rtc::builder()
            .set_rtp_mode(true)
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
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
            address,
            microphone,
            due: Instant::now(),
            sent: 0,
            start,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.rtc.is_alive() && self.rtc.is_connected()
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
        let level = ExtensionValues {
            audio_level: Some(if talking { -20 } else { -90 }),
            voice_activity: Some(talking),
            ..Default::default()
        };
        let time = (self.sent * 960) as u32;
        let write = RtpWrite::new(pt, self.sent.into(), time, Instant::now(), &payload[..]);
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

    fn drain(&mut self, hear: &mut impl FnMut(Heard)) {
        while self.rtc.is_alive() {
            match self.rtc.poll_output().unwrap() {
                Output::Timeout(due) => {
                    self.due = due;
                    return;
                }
                Output::Transmit(packet) => {
                    let _ = self.socket.send_to(&packet.contents, packet.destination);
                }
                Output::Event(Event::RtpPacket(packet)) => {
                    let part = |at: usize| packet.payload[at..at + 8].try_into().unwrap();
                    let sent = Duration::from_nanos(u64::from_be_bytes(part(4)));
                    hear(Heard {
                        speaker: u32::from_be_bytes(packet.payload[..4].try_into().unwrap()),
                        announced: packet.header.csrc[0],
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
