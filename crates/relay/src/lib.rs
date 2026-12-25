//! A voice server to build into a game server.
//!
//! Each player keeps one WebRTC connection with a fixed number of incoming
//! voices. The game says where everyone is, and the relay passes each player
//! the nearest people talking. Moving through a crowd changes who is heard,
//! never the connection.
//!
//! Every forwarded packet names its speaker: the only CSRC is their
//! [`PlayerId`]. Browsers offer it as `RTCRtpReceiver.getContributingSources()`.

mod crowd;
mod port;
mod relay;
mod worker;

pub use crowd::{Crowd, Place, PlayerId, Rules};
pub use port::{Arrivals, Entrance, Peer, Port, Streams};
pub use relay::{Config, Relay};
