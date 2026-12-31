//! What the phone apps share: everything but the views, the sound devices and
//! speech recognition, which each system does in its own way.
//!
//! The app gives a [`Phone`] its [`Sound`], its [`Speech`] and a [`Listener`],
//! calls what the user does, and draws [`Phone::screen`] and [`Phone::log`].

mod app;
mod files;
mod log;
mod management;
mod screen;
mod shares;
mod sound;
mod speech;

pub use app::tower::{TowerFrame, TowerLabel, TowerPart, TowerPoint, TowerShape};
pub use app::{ContactAct, Listener, Notice, Phone};
pub use files::{
    Attachment, FileKind, FileLimits, FileState, NewFile, Sending, file_limits, media_type_of,
};
pub use log::Line;
pub use management::{
    AccessPerson, ActiveInvite, MemberAct, Members, Permissions, ServerAct, SpaceChoice,
};
pub use screen::{
    Book, Caption, Conversation, Face, Group, Invitation, Invite, Place, Relation, Retention,
    Ringing, Room, Screen, Site, TowerSlot, Voice,
};
pub use shares::{
    Plane, Share, ShareFilm, ShareId, ShareSource, Size, Still, Watching, share_size,
};
pub use sound::{Sound, SoundLine, ring_tone};
pub use speech::Speech;

/// Why something did not work, for the user to read.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum Problem {
    #[error("{reason}")]
    Failed { reason: String },
}

impl From<anyhow::Error> for Problem {
    fn from(err: anyhow::Error) -> Self {
        let reason = format!("{err:#}");
        Self::Failed { reason }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for Problem {
    fn from(err: uniffi::UnexpectedUniFFICallbackError) -> Self {
        let reason = err.reason;
        Self::Failed { reason }
    }
}

uniffi::setup_scaffolding!();
