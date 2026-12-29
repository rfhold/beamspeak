//! Pretend sound devices and screens, for testing without real ones.

use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::Result;
use beamspeak_video::Order;
use beamspeak_voice::tone::{self, frequency, rms};
use beamspeak_voice::{FRAME, MonoFrame, StereoFrame};

use crate::audio::{Audio, Microphone, Speaker};
use crate::shares::{Film, Image};

const AMPLITUDE: f32 = 0.3;

/// A microphone that hears a steady tone, and speakers that record.
pub struct ToneAudio {
    hz: f64,
    recorder: Recorder,
}

impl ToneAudio {
    /// The microphone hears silence if `hz` is zero.
    pub fn new(hz: f64) -> (Self, Recorder) {
        let recorder = Recorder::default();
        let audio = Self {
            hz,
            recorder: recorder.clone(),
        };
        (audio, recorder)
    }
}

/// What has come out of the speakers.
#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Vec<[f32; 2]>>>);

#[derive(Debug, Clone, Copy)]
pub struct Heard {
    pub hz: f64,
    /// Root mean square level per channel.
    pub left: f32,
    pub right: f32,
}

impl Recorder {
    /// Summarizes what was played since the last call.
    pub fn take(&self) -> Heard {
        let recorded = std::mem::take(&mut *self.0.lock().unwrap());
        let channel = |i: usize| -> Vec<f32> { recorded.iter().map(|pair| pair[i]).collect() };
        let channels = [channel(0), channel(1)];
        let [left, right] = [rms(&channels[0]), rms(&channels[1])];
        Heard {
            hz: frequency(&channels[usize::from(right > left)]),
            left,
            right,
        }
    }
}

impl Audio for ToneAudio {
    fn microphone(&self) -> Result<Box<dyn Microphone>> {
        Ok(Box::new(ToneMicrophone {
            hz: self.hz,
            clock: Clock::start(),
        }))
    }

    fn speaker(&self) -> Result<Box<dyn Speaker>> {
        Ok(Box::new(RecordingSpeaker {
            recorder: self.recorder.clone(),
            clock: Clock::start(),
        }))
    }
}

/// Counts off frames in real time, as a sound card would.
struct Clock {
    start: Instant,
    frames: u32,
}

impl Clock {
    fn start() -> Self {
        Self {
            start: Instant::now(),
            frames: 0,
        }
    }

    /// The number of the next frame, once it is due.
    fn next(&mut self) -> Option<u32> {
        let due = self.start.elapsed() >= FRAME * self.frames;
        due.then(|| {
            self.frames += 1;
            self.frames - 1
        })
    }
}

struct ToneMicrophone {
    hz: f64,
    clock: Clock,
}

impl Microphone for ToneMicrophone {
    fn read(&mut self) -> Result<Option<MonoFrame>> {
        let next = self.clock.next();
        Ok(next.map(|frame| tone::frame(frame as usize, self.hz, AMPLITUDE)))
    }
}

struct RecordingSpeaker {
    recorder: Recorder,
    clock: Clock,
}

impl Speaker for RecordingSpeaker {
    fn wants_frame(&mut self) -> Result<bool> {
        Ok(self.clock.next().is_some())
    }

    fn play(&mut self, frame: &StereoFrame) {
        let (pairs, _) = frame.as_chunks::<2>();
        self.recorder.0.lock().unwrap().extend(pairs);
    }
}

/// Shows one color, given as blue, green and red, below a line that changes.
/// Plays a tone too, until nobody wants it any more.
pub fn play(film: Film, size: (usize, usize), bgr: [u8; 3], hz: f64) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut sound = Clock::start();
        let stride = size.0 * 4;
        let mut pixels = [bgr[0], bgr[1], bgr[2], 255].repeat(size.0 * size.1);
        loop {
            let Some(frame) = sound.next() else {
                thread::sleep(FRAME / 10);
                continue;
            };
            film.play(tone::frame(frame as usize, hz, AMPLITUDE).to_vec());
            if frame.is_multiple_of(2) {
                pixels[..stride].fill(frame as u8);
                if !film.show(&pixels, stride, size, Order::Bgra) {
                    return;
                }
            }
        }
    })
}

/// Blue, green and red of the pixel in the middle.
pub fn color(image: &Image) -> [u8; 3] {
    let at = (image.height / 2 * image.width + image.width / 2) * 4;
    image.pixels[at..at + 3].try_into().unwrap()
}
