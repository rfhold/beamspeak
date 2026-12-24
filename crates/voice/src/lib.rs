//! Voice processing without I/O, shared by the native and browser clients.

pub mod jitter;
pub mod proximity;
pub mod resample;
pub mod tone;
pub mod vad;

#[cfg(feature = "opus")]
pub mod codec;
#[cfg(feature = "opus")]
pub mod mixer;

use std::time::Duration;

pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME: Duration = Duration::from_millis(20);
/// Samples per channel in one frame.
pub const FRAME_SAMPLES: usize = 960;

/// One frame of microphone audio, in -1.0..=1.0.
pub type MonoFrame = [f32; FRAME_SAMPLES];
/// One frame of interleaved left and right playback.
pub type StereoFrame = [f32; FRAME_SAMPLES * 2];
