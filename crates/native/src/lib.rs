//! The BeamSpeak client for desktop programs.
//!
//! [`Engine`] runs a [`beamspeak_core::Client`] on background threads and
//! gives it a network, WebRTC voice links, and sound devices.

mod audio;
mod captions;
pub mod cli;
mod device;
mod engine;
mod hex;
mod link;
mod sign_in;
mod socket;
#[cfg(feature = "speech-model")]
mod speech_model;
pub mod synthetic;

pub use audio::{Audio, Microphone, Speaker};
pub use captions::{Recognizer, Utterance};
pub use device::SystemAudio;
pub use engine::{Config, Engine};
pub use hex::Hex;
#[cfg(feature = "speech-model")]
pub use speech_model::SpeechModel;
