//! Screens, windows and cameras that people in voice show each other.

mod link;
mod receive;
mod rtp;
mod send;

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use beamspeak_core::ShareKind;
use beamspeak_video::{Order, Picture, fit};
use tokio::sync::watch;

pub(crate) use link::ShareLink;
use receive::Received;
use send::Place;

/// The largest size that others get.
pub const FULL: (usize, usize) = (1920, 1080);
/// As much of [`FULL`] as something of this size needs, upright or not.
pub fn fit_full(size: (usize, usize)) -> (usize, usize) {
    let most = match size.0 < size.1 {
        true => (FULL.1, FULL.0),
        false => FULL,
    };
    fit(size, most)
}

/// Pictures wait for whoever shows them, so there should not be more.
pub const RATE: u32 = 30;
/// Chunks of sound that may wait.
const SOUND_QUEUE: usize = 32;

/// Of the pixels in an [`Image`].
pub const ORDER: Order = match cfg!(target_os = "android") {
    true => Order::Rgba,
    false => Order::Bgra,
};

/// Ready to be drawn, with four bytes for each pixel in [`ORDER`].
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

impl From<&Picture> for Image {
    fn from(picture: &Picture) -> Self {
        let mut pixels = Vec::new();
        picture.write(&mut pixels, ORDER);
        Self {
            width: picture.width,
            height: picture.height,
            pixels,
        }
    }
}

/// The newest picture of everything that can be seen now.
#[derive(Debug, Clone, Default)]
pub struct Pictures {
    /// What others share, by [`beamspeak_core::Share::number`].
    pub others: BTreeMap<u32, Arc<Image>>,
    /// What the user shares, by [`beamspeak_core::Share::place`]. Small.
    pub own: BTreeMap<usize, Arc<Image>>,
}

pub(crate) type Gallery = Arc<watch::Sender<Pictures>>;

/// A screen, a window or a camera that the user chose. Dropping it stops it.
pub struct Capture {
    pub kind: ShareKind,
    pub(crate) reel: Arc<Reel>,
    pub(crate) sound: Option<Arc<Mutex<Receiver<Vec<f32>>>>>,
    source: Option<Box<dyn Any + Send>>,
}

/// Where what captures it puts the pictures. Dropping it ends the share, for
/// example because the window is gone.
pub struct Film {
    reel: Arc<Reel>,
    sound: Option<SyncSender<Vec<f32>>>,
}

impl Capture {
    pub fn new(kind: ShareKind, has_sound: bool) -> (Film, Self) {
        let reel = Arc::new(Reel::default());
        let (sender, receiver) = sync_channel(SOUND_QUEUE);
        let film = Film {
            reel: reel.clone(),
            sound: has_sound.then_some(sender),
        };
        let capture = Self {
            kind,
            reel,
            sound: has_sound.then(|| Arc::new(Mutex::new(receiver))),
            source: None,
        };
        (film, capture)
    }

    /// The newest picture, if there is one yet.
    pub fn picture(&self) -> Option<Arc<Picture>> {
        self.reel.state.lock().unwrap().picture.clone()
    }

    /// Drops this together with the capture.
    pub fn keep(&mut self, source: impl Any + Send) {
        self.source = Some(Box::new(source));
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.reel.change(|state| state.is_dropped = true);
    }
}

impl Film {
    /// Shows this from now on, at most [`RATE`] times a second. `false` once
    /// nobody wants it any more.
    pub fn show(&self, pixels: &[u8], stride: usize, size: (usize, usize), order: Order) -> bool {
        if size.0 < 2 || size.1 < 2 {
            return true;
        }
        let mut picture = Picture::default();
        picture.fill(pixels, stride, size.0, size.1, order);
        self.show_picture(picture)
    }

    pub fn show_picture(&self, picture: Picture) -> bool {
        self.reel.change(|state| {
            state.picture = Some(Arc::new(picture));
            state.count += 1;
            !state.is_dropped
        })
    }

    /// Adds sound at [`beamspeak_voice::SAMPLE_RATE`], in one channel.
    pub fn play(&self, samples: Vec<f32>) {
        if let Some(sound) = &self.sound {
            let _ = sound.try_send(samples);
        }
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.reel.change(|state| state.has_ended = true);
    }
}

/// Between whoever captures and whoever encodes.
#[derive(Default)]
pub(crate) struct Reel {
    state: Mutex<ReelState>,
    changed: Condvar,
}

#[derive(Default)]
struct ReelState {
    picture: Option<Arc<Picture>>,
    count: u64,
    /// The source has nothing more to show.
    has_ended: bool,
    /// The user does not share it any more.
    is_dropped: bool,
    is_woken: bool,
}

enum News {
    /// The newest picture, and its number.
    Picture(Arc<Picture>, u64),
    Nothing,
    Ended,
    Dropped,
}

impl Reel {
    fn change<T>(&self, change: impl FnOnce(&mut ReelState) -> T) -> T {
        let result = change(&mut self.state.lock().unwrap());
        self.changed.notify_all();
        result
    }

    /// Has the encoder look again whether there is something to do.
    fn wake(&self) {
        self.change(|state| state.is_woken = true);
    }

    /// Waits for something newer than picture `seen`, but no longer than this
    /// or until someone wakes it.
    fn wait(&self, seen: u64, patience: Duration) -> News {
        let look = |state: &mut ReelState| {
            state.is_woken = false;
            if state.is_dropped {
                return News::Dropped;
            }
            match &state.picture {
                Some(picture) if state.count != seen => News::Picture(picture.clone(), state.count),
                _ if state.has_ended => News::Ended,
                _ => News::Nothing,
            }
        };
        let mut state = self.state.lock().unwrap();
        let is_woken = state.is_woken;
        match look(&mut state) {
            News::Nothing if !is_woken => {
                look(&mut self.changed.wait_timeout(state, patience).unwrap().0)
            }
            news => news,
        }
    }
}

/// How much one connection may send, for all that the user shares.
#[derive(Default)]
struct Budget {
    /// A second.
    bits: AtomicU64,
    /// How many pictures are being sent.
    shares: AtomicU64,
}

impl Budget {
    /// In kbit/s, with some left for repeats and sound.
    fn for_each_share(&self) -> u64 {
        let shares = self.shares.load(Ordering::Relaxed).max(1);
        self.bits.load(Ordering::Relaxed) * 9 / 10_000 / shares
    }
}

struct Clock(Instant);

impl Clock {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    /// Counts `rate` a second.
    pub fn at(&self, rate: u32) -> i64 {
        (self.0.elapsed().as_micros() * u128::from(rate) / 1_000_000) as i64
    }
}
