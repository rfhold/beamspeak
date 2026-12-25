//! A tower whose floors are servers.
//!
//! An open lift runs up the middle. On every floor there is a server to
//! either side: its lobby, and beyond that a corridor with a room for each of
//! its channels. Whoever is near a lobby or a room is connected to it.
//!
//! This decides where things are and who hears whom, and nothing about how it
//! looks. One server is home to the tower. It keeps the [`Layout`] and the
//! [`Lift`] as shared objects, so everyone there is in the same tower.
//!
//! Positions are in meters, right-handed with +Y up. The tower is open to the
//! front, +Z, and servers extend along X.

mod layout;
mod lift;
mod plan;
mod sound;

pub use anyhow::Result;
pub use layout::{Layout, Site, Slot};
pub use lift::Lift;
pub use plan::*;
pub use sound::{HEARING, visits};

/// The channel on the home server for everyone in the tower.
pub const CHANNEL: &str = "tower";
/// The names of the shared objects.
pub const LAYOUT: &str = "layout";
pub const LIFT: &str = "lift";
