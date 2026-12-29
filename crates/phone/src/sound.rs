//! Sound devices that the app operates.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use beamspeak_native::{Audio, Microphone, Speaker};
use beamspeak_voice::{FRAME_SAMPLES, MonoFrame, StereoFrame};

use crate::Problem;

/// The phone's microphone and speakers, at 48 kHz. Called on a thread of its
/// own, so these may take a while.
#[uniffi::export(with_foreign)]
pub trait Sound: Send + Sync {
    /// Begins to call [`SoundLine::recorded`]. The device should remove the echo
    /// of what it plays.
    fn open_microphone(&self, line: Arc<SoundLine>) -> Result<(), Problem>;
    fn close_microphone(&self);
    /// Gets ready to play.
    fn open_speaker(&self, line: Arc<SoundLine>) -> Result<(), Problem>;
    fn close_speaker(&self);
    /// Queues 20 ms, left and right in turn. [`SoundLine::played`] has to follow
    /// once that is over.
    fn play(&self, samples: Vec<f32>);
}

/// Frames that wait for the speaker, so that it never runs dry.
const QUEUED: usize = 4;
/// Samples from the microphone that may wait. Older ones are lost.
const RECORDED: usize = 10 * FRAME_SAMPLES;

/// What the devices report to. Each opening of one has its own, so that what is
/// late cannot disturb the next.
#[derive(Default, uniffi::Object)]
pub struct SoundLine {
    recorded: Mutex<VecDeque<f32>>,
    queued: AtomicUsize,
    failure: Mutex<Option<String>>,
}

#[uniffi::export]
impl SoundLine {
    /// Takes what the microphone heard, in one channel.
    pub fn recorded(&self, samples: Vec<f32>) {
        let mut recorded = self.recorded.lock().unwrap();
        recorded.extend(samples);
        let excess = recorded.len().saturating_sub(RECORDED);
        recorded.drain(..excess);
    }

    /// One call of [`Sound::play`] is over.
    pub fn played(&self) {
        let less = |queued: usize| Some(queued.saturating_sub(1));
        let _ = (self.queued).try_update(Ordering::Relaxed, Ordering::Relaxed, less);
    }

    /// The device is gone. It is opened again after a while.
    pub fn failed(&self, reason: String) {
        *self.failure.lock().unwrap() = Some(reason);
    }
}

impl SoundLine {
    fn check(&self) -> Result<()> {
        match &*self.failure.lock().unwrap() {
            Some(reason) => Err(anyhow!("{reason}")),
            None => Ok(()),
        }
    }
}

/// Lets the engine use them.
pub struct PhoneAudio(pub Arc<dyn Sound>);

impl Audio for PhoneAudio {
    fn microphone(&self) -> Result<Box<dyn Microphone>> {
        let line = Arc::new(SoundLine::default());
        let device = OpenMicrophone {
            sound: Arc::clone(&self.0),
            line: Arc::clone(&line),
        };
        self.0.open_microphone(line)?;
        Ok(Box::new(device))
    }

    fn speaker(&self) -> Result<Box<dyn Speaker>> {
        let line = Arc::new(SoundLine::default());
        let device = OpenSpeaker {
            sound: Arc::clone(&self.0),
            line: Arc::clone(&line),
        };
        self.0.open_speaker(line)?;
        Ok(Box::new(device))
    }
}

struct OpenMicrophone {
    sound: Arc<dyn Sound>,
    line: Arc<SoundLine>,
}

impl Microphone for OpenMicrophone {
    fn read(&mut self) -> Result<Option<MonoFrame>> {
        self.line.check()?;
        let mut recorded = self.line.recorded.lock().unwrap();
        if recorded.len() < FRAME_SAMPLES {
            return Ok(None);
        }
        let mut frame = [0.0; FRAME_SAMPLES];
        for (sample, recorded) in frame.iter_mut().zip(recorded.drain(..FRAME_SAMPLES)) {
            *sample = recorded;
        }
        Ok(Some(frame))
    }
}

impl Drop for OpenMicrophone {
    fn drop(&mut self) {
        self.sound.close_microphone();
    }
}

struct OpenSpeaker {
    sound: Arc<dyn Sound>,
    line: Arc<SoundLine>,
}

impl Speaker for OpenSpeaker {
    fn wants_frame(&mut self) -> Result<bool> {
        self.line.check()?;
        Ok(self.line.queued.load(Ordering::Relaxed) < QUEUED)
    }

    fn play(&mut self, frame: &StereoFrame) {
        self.line.queued.fetch_add(1, Ordering::Relaxed);
        self.sound.play(frame.to_vec());
    }
}

impl Drop for OpenSpeaker {
    fn drop(&mut self) {
        self.sound.close_speaker();
    }
}

/// A WAV file to repeat while someone calls, for phones whose own ringtone
/// apps cannot play.
#[uniffi::export]
pub fn ring_tone() -> Vec<u8> {
    const RATE: u32 = 24_000;
    let ring = beamspeak_core::Sound::Ring;
    let count = (ring.period() * RATE as f32) as u32;
    let size = 2 * count;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    // Uncompressed, one channel.
    wav.extend([1u16, 1].map(u16::to_le_bytes).concat());
    wav.extend([RATE, 2 * RATE].map(u32::to_le_bytes).concat());
    wav.extend([2u16, 16].map(u16::to_le_bytes).concat());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    for i in 0..count {
        let sample = ring.sample(i as f32 / RATE as f32) * f32::from(i16::MAX);
        wav.extend((sample as i16).to_le_bytes());
    }
    wav
}
