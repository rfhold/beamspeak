//! Connections to other servers on behalf of clients, whose IP addresses
//! those servers then never see.
//!
//! Messages travel through the client's own connection and voice through one
//! port. Voice stays encrypted between the client and the other server;
//! only the addresses on the packets change here.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message, Signal};
use beamspeak_relay::{Arrivals, Entrance, Peer, Port, Streams};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpStream, UdpSocket, lookup_host};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio::time::{interval, timeout};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message as Frame};
use tokio_tungstenite::{MaybeTlsStream, client_async_tls_with_config};

use crate::connection::{MAX_MESSAGE_BYTES, PING_INTERVAL};
use crate::hub::Outbox;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(2);
/// Shorter than for clients, as another machine may have taken over.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Messages waiting for the other server.
const BACKLOG: usize = 64;
/// More than any network carries in one piece.
const MAX_DATAGRAM: usize = 2048;

#[derive(Debug, Clone)]
pub struct Config {
    /// The servers that clients may reach, as `ws://` or `wss://`. See
    /// [`crate::Config::on_change`] for changing them later.
    pub neighbors: Vec<String>,
    /// Where clients reach this machine. It may belong to a router that
    /// forwards the port.
    pub address: IpAddr,
    /// Port for voice, for UDP and also for TCP if nothing else uses that. 0
    /// lets the system choose.
    pub port: u16,
}

pub struct Gateway {
    neighbors: watch::Sender<Vec<String>>,
    voice: Arc<Forwarder>,
    receiver: AbortHandle,
}

impl Gateway {
    pub async fn start(config: Config) -> Result<Self> {
        for url in &config.neighbors {
            ensure!(pb::address(url).is_some(), "{url} is not a server");
        }
        let port = Port::bind(SocketAddr::new(config.address, config.port));
        let port = port.with_context(|| format!("cannot use UDP port {}", config.port))?;
        let (streams, arrivals) = Streams::accept(port.tcp)?;
        let voice = Arc::new(Forwarder {
            socket: UdpSocket::from_std(port.udp)?,
            streams,
            entrance: port.entrance,
            routes: Mutex::default(),
        });
        let receiver = tokio::spawn({
            let voice = Arc::clone(&voice);
            async move { tokio::join!(voice.receive(), voice.receive_streams(arrivals)) }
        });
        Ok(Self {
            neighbors: watch::Sender::new(config.neighbors),
            voice,
            receiver: receiver.abort_handle(),
        })
    }

    /// Where clients send voice for other servers.
    pub fn entrance(&self) -> Entrance {
        self.voice.entrance
    }

    /// Replaces the servers that clients may reach, and disconnects them from
    /// the others.
    pub fn set_neighbors(&self, neighbors: Vec<String>) {
        self.neighbors.send_replace(neighbors);
    }

    /// Connects to a neighbor. `None` if `url` is not one.
    pub fn open(&self, number: u32, url: &str, outbox: Outbox) -> Option<Tunnel> {
        let address = pb::address(url)?;
        let mut neighbors = self.neighbors.subscribe();
        let leads_there = |url: &&String| pb::address(url).as_ref() == Some(&address);
        let url = neighbors.borrow().iter().find(leads_there)?.clone();
        let (sender, messages) = mpsc::channel(BACKLOG);
        let voice = Arc::clone(&self.voice);
        let task = tokio::spawn(async move {
            let removed = async {
                let _ = neighbors.wait_for(|all| !all.contains(&url)).await;
            };
            let result = tokio::select! {
                result = converse(&url, number, messages, &outbox, &voice) => result,
                () = removed => Err(anyhow!("this server no longer connects to that one")),
            };
            let reason = match result {
                Ok(()) => "connection lost".into(),
                Err(err) => format!("{err:#}"),
            };
            let close = pb::GatewayClose {
                tunnel: number,
                reason,
            };
            // After whatever the neighbor sent last.
            outbox.send_patiently(Body::GatewayClose(close)).await;
        });
        Some(Tunnel {
            sender,
            task: task.abort_handle(),
        })
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.receiver.abort();
    }
}

/// One client's connection to one neighbor. Dropping it closes that.
pub struct Tunnel {
    sender: mpsc::Sender<Bytes>,
    task: AbortHandle,
}

impl Tunnel {
    /// Returns whether there was room.
    pub fn send(&self, envelope: Bytes) -> bool {
        self.sender.try_send(envelope).is_ok()
    }

    pub fn is_open(&self) -> bool {
        !self.task.is_finished()
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn converse(
    url: &str,
    tunnel: u32,
    mut messages: mpsc::Receiver<Bytes>,
    outbox: &Outbox,
    voice: &Arc<Forwarder>,
) -> Result<()> {
    // Fails harmlessly if a backend was already chosen.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let connecting = timeout(CONNECT_TIMEOUT, async {
        let tcp = dial(url).await?;
        Ok(client_async_tls_with_config(url, tcp, Some(limits), None).await?)
    });
    let connected: Result<_> = connecting.await.context("the server did not respond")?;
    let (socket, _) = connected?;
    let peer = match socket.get_ref() {
        MaybeTlsStream::Plain(tcp) => tcp.peer_addr()?,
        MaybeTlsStream::Rustls(tls) => tls.get_ref().0.peer_addr()?,
        _ => bail!("unknown kind of connection"),
    };
    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = interval(PING_INTERVAL);
        loop {
            let frame = tokio::select! {
                message = messages.recv() => match message {
                    Some(message) => Frame::Binary(message),
                    None => return Ok(()),
                },
                _ = ping.tick() => Frame::Ping(Default::default()),
            };
            sink.send(frame).await?;
        }
    };
    let read = async {
        // Replaced when the client reconnects its voice.
        let mut _passage = None;
        while let Some(frame) = timeout(IDLE_TIMEOUT, stream.next()).await? {
            let Frame::Binary(mut bytes) = frame? else {
                continue;
            };
            let envelope = Envelope::decode(bytes.clone())?;
            if let Some(Body::RtcSignal(mut signal)) = envelope.body
                && let Some(Signal::AnswerSdp(answer)) = &signal.signal
            {
                let (answer, passage) = voice.redirect(answer, peer.ip()).await?;
                _passage = Some(passage);
                signal.signal = Some(Signal::AnswerSdp(answer));
                let body = Body::RtcSignal(signal);
                bytes = Envelope::new(envelope.request_id, body)
                    .encode_to_vec()
                    .into();
            }
            let data = pb::GatewayData {
                tunnel,
                envelope: bytes,
            };
            // Waiting holds up the neighbor instead of the client's other
            // connections.
            outbox.send_patiently(Body::GatewayData(data)).await;
        }
        Ok(())
    };
    tokio::select! {
        result = write => result,
        result = read => result,
    }
}

/// Tries every address that the name has, as some may be of machines that are
/// gone.
async fn dial(url: &str) -> Result<TcpStream> {
    let address = pb::address(url).context("that address is not usable")?;
    let mut problem = anyhow!("the server has no address");
    for address in lookup_host(&address).await? {
        match timeout(ADDRESS_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(tcp)) => {
                tcp.set_nodelay(true)?;
                return Ok(tcp);
            }
            Ok(Err(err)) => problem = err.into(),
            Err(_) => problem = anyhow!("the server did not respond"),
        }
    }
    Err(problem)
}

/// Moves voice packets between clients and neighbors.
struct Forwarder {
    /// Faces the clients, like `streams`.
    socket: UdpSocket,
    streams: Arc<Streams>,
    /// Where they send to.
    entrance: Entrance,
    routes: Mutex<Routes>,
}

#[derive(Default)]
struct Routes {
    /// By the name that the neighbor's relay gave the connection. Clients
    /// mention it before anything else.
    by_name: HashMap<String, Arc<Route>>,
    by_client: HashMap<Peer, Arc<Route>>,
}

struct Route {
    name: String,
    /// Faces the neighbor, and nobody else.
    socket: UdpSocket,
    client: Mutex<Option<Peer>>,
}

/// Keeps a route open.
struct Passage {
    forwarder: Arc<Forwarder>,
    route: Arc<Route>,
    task: AbortHandle,
}

impl Drop for Passage {
    fn drop(&mut self) {
        self.task.abort();
        let mut routes = self.forwarder.routes.lock().unwrap();
        routes.by_name.remove(&self.route.name);
        let route = &self.route;
        routes.by_client.retain(|_, it| !Arc::ptr_eq(it, route));
    }
}

impl Forwarder {
    /// Opens a route to where `answer` leads, and has it lead here instead.
    async fn redirect(
        self: &Arc<Self>,
        answer: &str,
        neighbor: IpAddr,
    ) -> Result<(String, Passage)> {
        let name = answer
            .lines()
            .find_map(|it| it.strip_prefix("a=ice-ufrag:"));
        let name = name.context("the answer has no name")?.trim().to_string();
        let target = answer.lines().filter_map(candidate).find(|it| !it.tcp);
        let target = target.context("the answer has no address")?.address;
        // Otherwise a neighbor could aim clients' packets at anyone. Servers
        // on this very machine may announce its public address.
        let expected =
            target.ip() == neighbor.to_canonical() || neighbor.to_canonical().is_loopback();
        ensure!(expected, "the server's voice is at another address");

        let socket = UdpSocket::bind(unspecified(target.ip())).await?;
        socket.connect(target).await?;
        let route = Arc::new(Route {
            name: name.clone(),
            socket,
            client: Mutex::default(),
        });
        let mut routes = self.routes.lock().unwrap();
        ensure!(!routes.by_name.contains_key(&name), "that name is taken");
        routes.by_name.insert(name, Arc::clone(&route));
        drop(routes);
        let task = tokio::spawn(route.clone().send_back(Arc::clone(self)));
        let passage = Passage {
            forwarder: Arc::clone(self),
            route,
            task: task.abort_handle(),
        };

        let Entrance { address, tcp } = self.entrance;
        let lines = answer.split_inclusive('\n').map(|line| {
            match candidate(line) {
                None => return line.to_string(),
                Some(theirs) if theirs.tcp && !tcp => return String::new(),
                Some(_) => {}
            }
            let mut fields: Vec<String> = line.split(' ').map(Into::into).collect();
            fields[4] = address.ip().to_string();
            fields[5] = address.port().to_string();
            fields.join(" ")
        });
        Ok((lines.collect(), passage))
    }

    /// Passes on what clients send.
    async fn receive(&self) {
        let mut buffer = [0; MAX_DATAGRAM];
        loop {
            // Errors are about earlier packets, which are lost anyway.
            let Ok((length, address)) = self.socket.recv_from(&mut buffer).await else {
                continue;
            };
            self.pass_on(
                &buffer[..length],
                Peer {
                    address,
                    tcp: false,
                },
            );
        }
    }

    async fn receive_streams(&self, mut arrivals: Arrivals) {
        while let Some((address, packet)) = arrivals.recv().await {
            self.pass_on(&packet, Peer { address, tcp: true });
        }
    }

    fn pass_on(&self, packet: &[u8], client: Peer) {
        if let Some(route) = self.route(client, packet) {
            let _ = route.socket.try_send(packet);
        }
    }

    fn route(&self, client: Peer, packet: &[u8]) -> Option<Arc<Route>> {
        let mut routes = self.routes.lock().unwrap();
        if let Some(name) = stun_recipient(packet)
            && let Some(route) = routes.by_name.get(name).cloned()
        {
            // Also covers clients whose address changes.
            let before = route.client.lock().unwrap().replace(client);
            if before != Some(client) {
                if let Some(before) = before
                    && let Entry::Occupied(entry) = routes.by_client.entry(before)
                    // Someone else may have that address by now.
                    && Arc::ptr_eq(entry.get(), &route)
                {
                    entry.remove();
                }
                routes.by_client.insert(client, Arc::clone(&route));
            }
            return Some(route);
        }
        routes.by_client.get(&client).cloned()
    }
}

impl Route {
    /// Passes on what the neighbor sends.
    async fn send_back(self: Arc<Self>, forwarder: Arc<Forwarder>) {
        let mut buffer = [0; MAX_DATAGRAM];
        loop {
            let Ok(length) = self.socket.recv(&mut buffer).await else {
                // The neighbor's port may be closed only for a moment.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let client = *self.client.lock().unwrap();
            let packet = &buffer[..length];
            match client {
                Some(Peer { address, tcp: true }) => forwarder.streams.send(packet, address),
                Some(Peer { address, .. }) => {
                    let _ = forwarder.socket.try_send_to(packet, address);
                }
                None => {}
            }
        }
    }
}

/// Any address and port of the same family.
fn unspecified(address: IpAddr) -> SocketAddr {
    let any: IpAddr = match address {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(any, 0)
}

/// The address in an SDP line, if that is what the line is for.
fn candidate(line: &str) -> Option<Peer> {
    let fields: Vec<&str> = line.strip_prefix("a=candidate:")?.split(' ').collect();
    let [_, _, kind, _, ip, port, ..] = fields[..] else {
        return None;
    };
    Some(Peer {
        address: SocketAddr::new(ip.parse().ok()?, port.parse().ok()?),
        tcp: kind.eq_ignore_ascii_case("tcp"),
    })
}

/// The name of the connection that a STUN binding request is for.
fn stun_recipient(packet: &[u8]) -> Option<&str> {
    const HEADER: usize = 20;
    const BINDING_REQUEST: [u8; 2] = [0, 1];
    const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
    const USERNAME: u16 = 6;
    if packet.get(..2)? != BINDING_REQUEST || packet.get(4..8)? != COOKIE {
        return None;
    }
    let mut attributes = packet.get(HEADER..)?;
    loop {
        let (kind, rest) = attributes.split_first_chunk::<2>()?;
        let (length, rest) = rest.split_first_chunk::<2>()?;
        let length = usize::from(u16::from_be_bytes(*length));
        let value = rest.get(..length)?;
        if u16::from_be_bytes(*kind) == USERNAME {
            return std::str::from_utf8(value).ok()?.split(':').next();
        }
        attributes = rest.get(length.next_multiple_of(4)..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_requests_name_their_recipient() {
        let mut packet = vec![0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42];
        packet.extend([7; 12]);
        packet.extend([0x80, 0x22, 0, 3, b'x', b'y', b'z', 0]);
        packet.extend([0, 6, 0, 7]);
        packet.extend(b"them:me\0");
        assert_eq!(stun_recipient(&packet), Some("them"));
        for length in 0..packet.len() - 1 {
            assert_eq!(stun_recipient(&packet[..length]), None);
        }
        packet[1] = 0x11;
        assert_eq!(stun_recipient(&packet), None);
    }

    #[test]
    fn addresses_are_found_in_answers() {
        let line = "a=candidate:1 1 udp 2130706175 10.0.0.7 8080 typ host\r\n";
        let address = "10.0.0.7:8080".parse().unwrap();
        assert_eq!(
            candidate(line),
            Some(Peer {
                address,
                tcp: false
            })
        );
        let line = "a=candidate:1 1 tcp 2105458943 10.0.0.7 8080 typ host tcptype passive\r\n";
        assert_eq!(candidate(line), Some(Peer { address, tcp: true }));
        assert_eq!(candidate("a=candidate:1 1 udp"), None);
        assert_eq!(candidate("a=ice-lite"), None);
    }
}
