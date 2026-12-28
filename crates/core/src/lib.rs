//! The BeamSpeak client without any I/O.
//!
//! [`Session`] holds every rule a client follows with one server: login,
//! reconnecting, channel membership, and who calls whom for voice. [`Client`]
//! combines the sessions with several. The native and browser clients feed it
//! what happens and carry out the [`Output`]s it returns.
//! Whatever interfaces should show alike is decided here too.

mod accounts;
mod client;
mod contacts;
mod identity;
mod invite;
mod keys;
mod letters;
mod markdown;
mod session;
mod state;

pub use accounts::{Grant, PassProblem, accounts_in, greeting, sign_in_link};
pub use beamspeak_media::Frames;
pub use beamspeak_protocol::{
    IceServer, MAX_ALIAS_CHARS, MAX_INVITED, MAX_TEXT_BYTES, clean_alias, connection_address,
    find_mentions, open_mention,
};
pub use client::{Client, Destination, Guest, voice_number};
pub use contacts::ContactAction;
pub use identity::{Identity, hex, parse_hex};
pub use invite::{parse_contact, parse_server, put_first};
pub use keys::{Archive, expired as key_expired};
pub use markdown::{MENTION, is_web, link_mentions, markdown};
pub use session::{Call, Chat, Entry, Erase, MediaKey, Object, Output, Session, TICK, Talk};
pub use state::{
    Channel, ChannelAccess, Contact, Contacts, Direct, Earlier, Inviting, Keep, Limit, Link,
    LinkPhase, Member, NAME_DOTS, OpenInvite, Person, Preview, Relation, Remark, Roster, State,
    Status, Suggestion, glint, is_direct, name_dots, name_hue, voice_level,
};
