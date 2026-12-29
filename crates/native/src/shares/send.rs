//! What the user shares, on its way to the relay.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamspeak_core::{Frames, ShareKind};
use beamspeak_video::{CLOCK, Content, Encoder, Picture, fit};
use beamspeak_voice::{FRAME_SAMPLES, SAMPLE_RATE, codec};
use tokio::sync::mpsc;

use super::{Budget, Capture, Clock, Gallery, Image, News, RATE, Reel, fit_full};

/// The small size has so many times fewer columns and rows.
const SMALLER: usize = 4;
/// In kbit/s.
const FULL_RATES: (u64, u64) = (150, 2500);
const SMALL_RATES: (u64, u64) = (60, 200);
/// A picture that does not change gets sharper this often, and then is only
/// repeated for whoever missed it.
const SHARPENINGS: u32 = 10;
const SHARPEN_AFTER: Duration = Duration::from_millis(100);
const REPEAT_AFTER: Duration = Duration::from_secs(1);
/// With more than this waiting, pictures are left out.
const MAX_WAITING: usize = 4;
pub const QUEUE: usize = 32;

/// The tracks of a place, in the order that the relay expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Full,
    Small,
    Sound,
}

/// A picture or a bit of sound, encrypted.
pub struct Sealed {
    pub track: Track,
    pub time: u32,
    pub is_key: bool,
    pub data: Vec<u8>,
}

/// One of the places in a connection where the user can share something.
pub struct Place {
    pub index: usize,
    pub frames: Mutex<Frames>,
    /// Whether the relay asked for a key frame of the full and the small size.
    pub wanted: [AtomicBool; 2],
    pub budget: Arc<Budget>,
    pub clock: Arc<Clock>,
    pub out: mpsc::Sender<Sealed>,
}

impl Place {
    /// Sends this until it is not shared any more or the connection is gone.
    /// Calls `ended` if its source ends it.
    pub fn send(
        self: &Arc<Self>,
        capture: &Capture,
        gallery: Gallery,
        ended: impl FnOnce() + Send + 'static,
    ) {
        let camera = Camera {
            place: self.clone(),
            reel: capture.reel.clone(),
            content: match capture.kind {
                ShareKind::Camera => Content::Camera,
                _ => Content::Screen,
            },
            gallery,
            sizes: Default::default(),
        };
        let name = || std::thread::Builder::new().name("beamspeak-share".into());
        let _ = name().spawn(move || {
            if camera.run() {
                ended();
            }
        });
        if let Some(sound) = capture.sound.clone() {
            let place = self.clone();
            let _ = name().spawn(move || {
                let sound = sound.lock().unwrap();
                place.send_sound(|| sound.recv().ok());
            });
        }
    }

    fn seal(&self, track: Track, time: i64, is_key: bool, data: &[u8]) {
        let data = self.frames.lock().unwrap().encrypt(data);
        if let Some(data) = data {
            let sealed = Sealed {
                track,
                time: time as u32,
                is_key,
                data,
            };
            let _ = self.out.try_send(sealed);
        }
    }

    fn send_sound(&self, mut next: impl FnMut() -> Option<Vec<f32>>) {
        let Ok(mut encoder) = codec::Encoder::for_music() else {
            return;
        };
        let mut waiting = Vec::new();
        let mut time = 0;
        while let Some(samples) = next() {
            if self.out.is_closed() {
                return;
            }
            // Later after a pause, and otherwise as much as was sent.
            time = time.max(self.clock.at(SAMPLE_RATE) - i64::from(SAMPLE_RATE) / 5);
            waiting.extend(samples);
            let (frames, rest) = waiting.as_chunks::<FRAME_SAMPLES>();
            for frame in frames {
                if let Ok(data) = encoder.encode(frame) {
                    self.seal(Track::Sound, time, false, &data);
                }
                time += FRAME_SAMPLES as i64;
            }
            waiting = rest.to_vec();
        }
    }
}

struct Camera {
    place: Arc<Place>,
    reel: Arc<Reel>,
    content: Content,
    gallery: Gallery,
    sizes: [Option<Size>; 2],
}

struct Size {
    encoder: Encoder,
    size: (usize, usize),
    kbps: u32,
}

impl Camera {
    /// Returns whether the source ended it.
    fn run(mut self) -> bool {
        let budget = self.place.budget.clone();
        budget.shares.fetch_add(1, Ordering::Relaxed);
        let has_ended = self.film();
        budget.shares.fetch_sub(1, Ordering::Relaxed);
        has_ended
    }

    fn film(&mut self) -> bool {
        let shortest = Duration::from_secs(1) / RATE;
        let (mut shown, mut seen) = (None, 0);
        let mut repeats = 0;
        let mut last = Instant::now();
        loop {
            let patience = match repeats {
                0..SHARPENINGS => SHARPEN_AFTER,
                _ => REPEAT_AFTER,
            };
            let is_due = match self
                .reel
                .wait(seen, patience.saturating_sub(last.elapsed()))
            {
                News::Picture(picture, number) => {
                    let small = shrink(&picture, SMALLER);
                    self.preview(&small);
                    (shown, seen, repeats) = (Some((picture, small)), number, 0);
                    true
                }
                News::Nothing => last.elapsed() >= patience,
                News::Ended => return true,
                News::Dropped => return false,
            };
            if self.place.out.is_closed() {
                return false;
            }
            let wanted = &self.place.wanted;
            let is_wanted = wanted.iter().any(|it| it.load(Ordering::Relaxed));
            let Some((picture, small)) = &shown else {
                last = Instant::now();
                continue;
            };
            if !(is_due || is_wanted) {
                continue;
            }
            let waiting = self.place.out.max_capacity() - self.place.out.capacity();
            if self.place.frames.lock().unwrap().can_encrypt() && waiting <= MAX_WAITING {
                self.place
                    .encode(&mut self.sizes, self.content, picture, small);
            }
            repeats += 1;
            // Whatever comes sooner is only shown if nothing newer follows.
            std::thread::sleep(shortest.saturating_sub(last.elapsed()));
            last = Instant::now();
        }
    }

    fn preview(&self, small: &Picture) {
        let image = Arc::new(Image::from(small));
        self.gallery.send_modify(|pictures| {
            pictures.own.insert(self.place.index, image);
        });
    }
}

fn shrink(picture: &Picture, times: usize) -> Picture {
    let full = fit_full((picture.width, picture.height));
    let size = (full.0 / times, full.1 / times);
    // Both sides have to be even.
    let (width, height) = fit(size, size);
    picture.shrink(width, height)
}

impl Place {
    fn encode(
        &self,
        sizes: &mut [Option<Size>; 2],
        content: Content,
        picture: &Picture,
        small: &Picture,
    ) {
        let kbps = self.budget.for_each_share();
        let small_rate = (kbps / 5).clamp(SMALL_RATES.0, SMALL_RATES.1);
        let full_rate = (kbps.saturating_sub(small_rate)).clamp(FULL_RATES.0, FULL_RATES.1);
        let time = self.clock.at(CLOCK);

        let is_small_enough = fit_full((picture.width, picture.height));
        let shrunk;
        let full = if is_small_enough == (picture.width, picture.height) {
            picture
        } else {
            shrunk = shrink(picture, 1);
            &shrunk
        };
        let pictures = [
            (Track::Full, full, full_rate),
            (Track::Small, small, small_rate),
        ];
        for ((slot, (track, picture, kbps)), wanted) in
            sizes.iter_mut().zip(pictures).zip(&self.wanted)
        {
            // Asked for again if it fails.
            let is_wanted = wanted.swap(false, Ordering::Relaxed);
            let size = (picture.width, picture.height);
            let kbps = kbps as u32;
            if slot.as_ref().is_none_or(|it| it.size != size) {
                *slot = Size::new(size, kbps, content);
            }
            let Some(it) = slot else { continue };
            if it.kbps.abs_diff(kbps) * 10 > it.kbps && it.encoder.set_rate(kbps).is_ok() {
                it.kbps = kbps;
            }
            match it.encoder.encode(picture, time, is_wanted) {
                Ok(Some(encoded)) => self.seal(track, time, encoded.is_key, encoded.data),
                Ok(None) => {}
                Err(_) => *slot = None,
            }
        }
    }
}

impl Size {
    fn new(size: (usize, usize), kbps: u32, content: Content) -> Option<Self> {
        let encoder = Encoder::new(size.0, size.1, kbps, content).ok()?;
        Some(Self {
            encoder,
            size,
            kbps,
        })
    }
}
