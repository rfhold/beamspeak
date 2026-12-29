//! The BeamSpeak client for desktop programs and phones.
//!
//! [`Engine`] runs a [`beamspeak_core::Client`] on background threads and
//! gives it a network, WebRTC voice links, and sound devices. On phones, the app
//! brings its own sound and speech recognition.

mod audio;
mod captions;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod cli;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod device;
mod engine;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod files;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod hex;
mod link;
mod profile;
mod shares;
mod sign_in;
mod socket;
#[cfg(feature = "speech-model")]
mod speech_model;
pub mod synthetic;

pub use audio::{Audio, Microphone, Speaker};
pub use beamspeak_video::{Order, Picture};
pub use captions::{Recognizer, Utterance};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use device::SystemAudio;
pub use engine::{Config, Engine, Remote};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use hex::Hex;
pub use profile::Profile;
pub use shares::{Capture, FULL, Film, Image, ORDER, Pictures, RATE, fit_full};
#[cfg(feature = "speech-model")]
pub use speech_model::SpeechModel;
