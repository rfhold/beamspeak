//! The BeamSpeak client without any I/O.
//!
//! [`Session`] holds every rule a client follows with one server: login,
//! reconnecting, channel membership, and who calls whom for voice. [`Client`]
//! combines the sessions with several. The native and browser clients feed it
//! what happens and carry out the [`Output`]s it returns.
//! Whatever interfaces should show alike is decided here too.

mod client;
mod identity;
mod markdown;
mod session;
mod state;

pub use beamspeak_protocol::{IceServer, MAX_TEXT_BYTES};
pub use client::{Client, Destination, Guest, voice_number};
pub use identity::{Identity, hex};
pub use markdown::{is_web, markdown};
pub use session::{Call, Chat, Entry, Object, Output, Session, TICK};
pub use state::{Link, LinkPhase, Member, Remark, State, Status, name_hue};
