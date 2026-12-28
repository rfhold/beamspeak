//! What the phone apps share: everything but the views, the sound devices and
//! speech recognition, which each system does in its own way.
//!
//! The app gives a [`Phone`] its [`Sound`], its [`Speech`] and a [`Listener`],
//! calls what the user does, and draws [`Phone::screen`] and [`Phone::log`].

mod app;
mod log;
mod screen;
mod sound;
mod speech;

pub use app::{ContactAct, Listener, Phone};
pub use log::Line;
pub use screen::{
    Book, Caption, Conversation, Face, Group, Invitation, Invite, Place, Relation, Room, Screen,
    Site, Voice,
};
pub use sound::{Sound, SoundLine};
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
