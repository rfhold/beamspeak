//! Where clients send voice: a UDP port, and the TCP port of the same number
//! for browsers and networks that do not let UDP through.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use socket2::{Domain, SockRef, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

/// Holds a burst from everyone at once.
const UDP_BUFFER: usize = 8 << 20;
/// Packets waiting to be taken in, from all TCP connections.
const ARRIVALS: usize = 1024;
const MAX_STREAMS: usize = 2000;
/// Many people may share one address.
const MAX_STREAMS_PER_IP: usize = 50;
/// Browsers check their connections more often than that.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// More than any network carries in one piece.
const MAX_PACKET: usize = 2048;

/// How much may wait for one TCP connection. Any more is lost.
#[derive(Debug, Clone, Copy)]
pub struct Room {
    packets: usize,
    /// In bytes, once handed to the system.
    buffer: usize,
}

impl Room {
    /// Small, as voice that waits is late already.
    pub const VOICE: Self = Self {
        packets: 64,
        buffer: 16 << 10,
    };
    /// Holds whole pictures.
    pub const VIDEO: Self = Self {
        packets: 512,
        buffer: 128 << 10,
    };
}

/// Whom packets come from or go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Peer {
    pub address: SocketAddr,
    pub tcp: bool,
}

/// Where clients can send voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entrance {
    pub address: SocketAddr,
    /// Whether TCP works as well as UDP.
    pub tcp: bool,
}

impl fmt::Display for Entrance {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let kinds = if self.tcp { "UDP and TCP" } else { "UDP" };
        write!(f, "{} ({kinds})", self.address)
    }
}

pub struct Port {
    pub entrance: Entrance,
    pub udp: UdpSocket,
    /// Absent if something else uses that port.
    pub tcp: Option<TcpListener>,
}

impl Port {
    /// Opens a port for others to reach at `address`, which may belong to a
    /// router in front of this machine. Otherwise replies come from there too.
    pub fn bind(address: SocketAddr) -> io::Result<Self> {
        let udp = match bind_udp(address) {
            // The address is that of a router in front of this machine.
            Err(err) if err.kind() == ErrorKind::AddrNotAvailable => {
                let any: IpAddr = match address {
                    SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                    SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
                };
                bind_udp(SocketAddr::new(any, address.port()))
            }
            result => result,
        }?;
        let local = udp.local_addr()?;
        let tcp = TcpListener::bind(local)
            .and_then(|tcp| tcp.set_nonblocking(true).map(|()| tcp))
            .ok();
        let entrance = Entrance {
            address: SocketAddr::new(address.ip(), local.port()),
            tcp: tcp.is_some(),
        };
        Ok(Self { entrance, udp, tcp })
    }
}

fn bind_udp(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    // The system may allow less.
    socket.set_recv_buffer_size(UDP_BUFFER)?;
    socket.set_send_buffer_size(UDP_BUFFER)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

/// Open TCP connections. Each packet on them follows its length, as RFC 4571
/// describes.
#[derive(Default)]
pub struct Streams(Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>);

pub type Arrivals = mpsc::Receiver<(SocketAddr, Vec<u8>)>;

impl Streams {
    /// Accepts connections until the packets that arrive are dropped. Nothing
    /// arrives without a listener.
    pub fn accept(listener: Option<TcpListener>, room: Room) -> io::Result<(Arc<Self>, Arrivals)> {
        let streams = Arc::new(Self::default());
        let (sender, arrivals) = mpsc::channel(ARRIVALS);
        if let Some(listener) = listener {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            tokio::spawn(Arc::clone(&streams).listen(listener, room, sender));
        }
        Ok((streams, arrivals))
    }

    /// Loses the packet if the connection is slow or gone.
    pub fn send(&self, packet: &[u8], to: SocketAddr) {
        if let Some(stream) = self.0.lock().unwrap().get(&to)
            && let Ok(length) = u16::try_from(packet.len())
        {
            let _ = stream.try_send([&length.to_be_bytes(), packet].concat());
        }
    }

    async fn listen(
        self: Arc<Self>,
        listener: tokio::net::TcpListener,
        room: Room,
        sender: mpsc::Sender<(SocketAddr, Vec<u8>)>,
    ) {
        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                () = sender.closed() => return,
            };
            let Ok((stream, from)) = accepted else {
                // Too many open files, for example.
                sleep(Duration::from_millis(100)).await;
                continue;
            };
            let Some(outgoing) = self.admit(from, room.packets) else {
                continue;
            };
            let (streams, sender) = (Arc::clone(&self), sender.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = converse(stream, from, room.buffer, outgoing, &sender) => {}
                    () = sender.closed() => {}
                }
                streams.0.lock().unwrap().remove(&from);
            });
        }
    }

    fn admit(&self, from: SocketAddr, packets: usize) -> Option<mpsc::Receiver<Vec<u8>>> {
        let mut streams = self.0.lock().unwrap();
        let neighbors = streams.keys().filter(|it| it.ip() == from.ip()).count();
        if streams.len() >= MAX_STREAMS || neighbors >= MAX_STREAMS_PER_IP {
            return None;
        }
        let (sender, outgoing) = mpsc::channel(packets);
        streams.insert(from, sender);
        Some(outgoing)
    }
}

async fn converse(
    stream: TcpStream,
    from: SocketAddr,
    buffer: usize,
    mut outgoing: mpsc::Receiver<Vec<u8>>,
    arrivals: &mpsc::Sender<(SocketAddr, Vec<u8>)>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    SockRef::from(&stream).set_send_buffer_size(buffer)?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let read = async {
        loop {
            let packet = timeout(IDLE_TIMEOUT, read_packet(&mut reader)).await??;
            if arrivals.send((from, packet)).await.is_err() {
                return Ok(());
            }
        }
    };
    let write = async {
        while let Some(packet) = outgoing.recv().await {
            writer.write_all(&packet).await?;
        }
        Ok(())
    };
    tokio::select! {
        result = read => result,
        result = write => result,
    }
}

async fn read_packet(reader: &mut (impl AsyncReadExt + Unpin)) -> io::Result<Vec<u8>> {
    let length = reader.read_u16().await?.into();
    if length > MAX_PACKET {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut packet = vec![0; length];
    reader.read_exact(&mut packet).await?;
    Ok(packet)
}
