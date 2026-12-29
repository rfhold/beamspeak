//! The connections that share a port.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use str0m::change::SdpOffer;
use str0m::ice::StunMessage;
use str0m::net::{Protocol, Receive, TcpType, Transmit};
use str0m::{Candidate, Input, Rtc, RtcConfig};
use tokio::net::UdpSocket;

use crate::crowd::PlayerId;
use crate::port::{Arrivals, Entrance, Peer, Port, Room, Streams};

/// Accepts a client's SDP offer, and returns the answer.
pub(crate) fn answer(
    config: RtcConfig,
    entrance: Entrance,
    offer: &str,
) -> Result<(Box<Rtc>, String)> {
    let offer = SdpOffer::from_sdp_string(offer).context("bad offer")?;
    let mut rtc = config
        .set_ice_lite(true)
        .set_rtp_mode(true)
        .build(Instant::now());
    let Entrance { address, tcp } = entrance;
    rtc.add_local_candidate(Candidate::host(address, "udp")?);
    if tcp {
        let candidate = Candidate::builder().tcp().host(address);
        rtc.add_local_candidate(candidate.tcptype(TcpType::Passive).build()?);
    }
    let answer = rtc.sdp_api().accept_offer(offer)?;
    Ok((Box::new(rtc), answer.to_sdp_string()))
}

/// Random, and new for every connection.
pub(crate) fn name(rtc: &mut Rtc) -> String {
    rtc.direct_api().local_ice_credentials().ufrag
}

pub(crate) struct Wire {
    socket: UdpSocket,
    streams: Arc<Streams>,
    address: SocketAddr,
    /// Players by the name their connection checks carry.
    names: HashMap<String, PlayerId>,
    /// Whose packets come from where, as learned from those checks.
    sources: HashMap<Peer, PlayerId>,
}

impl Wire {
    pub fn open(port: Port, room: Room) -> io::Result<(Self, Arrivals)> {
        let (streams, arrivals) = Streams::accept(port.tcp, room)?;
        let wire = Self {
            socket: UdpSocket::from_std(port.udp)?,
            streams,
            address: port.entrance.address,
            names: HashMap::new(),
            sources: HashMap::new(),
        };
        Ok((wire, arrivals))
    }

    pub async fn readable(&self) {
        let _ = self.socket.readable().await;
    }

    pub fn receive(&self, buffer: &mut [u8]) -> io::Result<(usize, Peer)> {
        let (length, address) = self.socket.try_recv_from(buffer)?;
        let tcp = false;
        Ok((length, Peer { address, tcp }))
    }

    pub fn add(&mut self, name: &str, id: PlayerId) {
        self.names.insert(name.into(), id);
        // Whatever they connected from before.
        self.sources.retain(|_, player| *player != id);
    }

    /// Hands a packet to the connection that it belongs to, and returns whose
    /// that is.
    pub fn deliver<P>(
        &mut self,
        packet: &[u8],
        from: Peer,
        players: &mut HashMap<PlayerId, P>,
        rtc: fn(&mut P) -> &mut Rtc,
    ) -> Option<PlayerId> {
        let proto = match from.tcp {
            true => Protocol::Tcp,
            false => Protocol::Udp,
        };
        let receive = Receive {
            proto,
            source: from.address,
            destination: self.address,
            contents: packet.try_into().ok()?,
        };
        let input = Input::Receive(Instant::now(), receive);
        // Checks go by name. Their address may have belonged to someone else a
        // moment ago.
        let check = StunMessage::parse(packet).ok();
        let id = match &check {
            Some(check) => *self.names.get(check.split_username()?.0)?,
            None => *self.sources.get(&from)?,
        };
        let rtc = rtc(players.get_mut(&id)?);
        if !rtc.accepts(&input) {
            return None;
        }
        if check.is_some() {
            self.sources.insert(from, id);
        }
        if rtc.handle_input(input).is_err() {
            rtc.disconnect();
        }
        Some(id)
    }

    pub fn send(&self, packet: &Transmit) {
        let (contents, to) = (&packet.contents, packet.destination);
        if packet.proto == Protocol::Tcp {
            self.streams.send(contents, to);
        } else {
            // Lost if the system is overloaded. Voice cannot wait.
            let _ = self.socket.try_send_to(contents, to);
        }
    }

    /// Forgets whoever is not among the players any more.
    pub fn keep<P>(&mut self, players: &HashMap<PlayerId, P>, name: fn(&P) -> &str) {
        if self.names.len() > players.len() {
            self.names.retain(|known, id| {
                let player = players.get(id);
                player.is_some_and(|player| name(player) == known)
            });
            self.sources.retain(|_, id| players.contains_key(id));
        }
    }
}
