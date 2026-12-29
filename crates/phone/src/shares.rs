//! Screens and cameras that people in voice show each other.
//!
//! Pixels pass by address, as there are too many of them to copy more often
//! than necessary.

use std::slice;
use std::sync::{Arc, Mutex};

use beamspeak_core::{ShareKind, ShareSize, State};
use beamspeak_native::{Capture, Film, Image, ORDER, Picture, fit_full};

/// Tells apart everything that is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShareId {
    Other {
        number: u32,
    },
    /// Something of the user's own.
    Own {
        place: u32,
    },
}

/// How much of it the user gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Watching {
    /// Nothing until they ask for it.
    Not,
    /// Without its sound.
    Small,
    Full,
}

/// Something that is shared where the user is in voice.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Share {
    pub id: ShareId,
    /// Says what it is and whose.
    pub title: String,
    /// Who watches it, if it is the user's own.
    pub audience: String,
    pub is_camera: bool,
    pub watching: Watching,
}

/// What others share, then what the user does.
pub fn shares(voice: &State) -> Vec<Share> {
    if !voice.in_voice {
        return Vec::new();
    }
    let share = |id, share: &beamspeak_core::Share| Share {
        id,
        title: voice.share_title(share),
        audience: match id {
            ShareId::Other { .. } => String::new(),
            ShareId::Own { .. } => voice.share_audience(share),
        },
        is_camera: share.kind == ShareKind::Camera,
        watching: match share.watching {
            None => Watching::Not,
            Some(ShareSize::Small) => Watching::Small,
            Some(ShareSize::Full) => Watching::Full,
        },
    };
    let others = voice.shown().map(|(it, _)| {
        let number = it.number;
        share(ShareId::Other { number }, it)
    });
    let own = voice.sharing().filter_map(|it| {
        let place = u32::try_from(it.place?).ok()?;
        Some(share(ShareId::Own { place }, it))
    });
    others.chain(own).collect()
}

/// What captures a screen or a camera.
#[uniffi::export(with_foreign)]
pub trait ShareSource: Send + Sync {
    /// Nobody wants its pictures any more. Called once, on any thread.
    fn stop(&self);
}

/// Stops the source once the engine lets go of the capture.
struct Stop(Arc<dyn ShareSource>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Takes the pictures of something that the user shares.
#[derive(uniffi::Object)]
pub struct ShareFilm(Mutex<Option<Film>>);

/// One of the parts of a picture from a camera: the brightness, or one color.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct Plane {
    pub address: u64,
    pub length: u64,
    /// Bytes from one row to the next, and from one pixel to the next.
    pub stride: u32,
    pub step: u32,
}

#[uniffi::export]
impl ShareFilm {
    /// Shows these pixels, turned clockwise by so many quarters. Each has four
    /// bytes: red, green, blue on Android, and blue, green, red elsewhere. They
    /// have to stay at `address` until this returns. `false` once nobody wants
    /// them any more.
    pub fn show(
        &self,
        address: u64,
        length: u64,
        stride: u32,
        width: u32,
        height: u32,
        quarters: u32,
    ) -> bool {
        let (stride, width, height) = (stride as usize, width as usize, height as usize);
        let is_whole = width >= 2
            && height >= 2
            && stride >= width * 4
            && length as usize >= stride * (height - 1) + width * 4;
        // SAFETY: The caller keeps so many bytes there for now.
        let pixels = unsafe { bytes(address, length) };
        self.film(|film| match pixels.filter(|_| is_whole) {
            Some(pixels) if quarters.is_multiple_of(4) => {
                film.show(pixels, stride, (width, height), ORDER)
            }
            Some(pixels) => {
                let mut picture = Picture::default();
                picture.fill(pixels, stride, width, height, ORDER);
                film.show_picture(picture.turn(quarters))
            }
            None => true,
        })
    }

    /// As [`Self::show`], for a brightness and two colors of half the size,
    /// turned clockwise by so many quarters.
    pub fn show_planes(&self, planes: Vec<Plane>, width: u32, height: u32, quarters: u32) -> bool {
        // SAFETY: The caller keeps so many bytes there for now.
        let read = |it: &Plane| unsafe { bytes(it.address, it.length) };
        let read = |it: &Plane| Some((read(it)?, it.stride as usize, it.step as usize));
        let planes: Option<Vec<_>> = planes.iter().map(read).collect();
        let size = (width as usize, height as usize);
        let picture = planes.and_then(|it| assemble(&it, size));
        self.film(|film| match picture {
            Some(picture) => film.show_picture(picture.turn(quarters)),
            None => true,
        })
    }

    /// Plays this along, in one channel at 48 kHz.
    pub fn play(&self, samples: Vec<f32>) {
        self.film(|film| {
            film.play(samples);
            true
        });
    }

    /// Ends the share, for example because the system did.
    pub fn end(&self) {
        *self.0.lock().unwrap() = None;
    }
}

impl ShareFilm {
    pub fn new(
        is_camera: bool,
        has_sound: bool,
        source: Arc<dyn ShareSource>,
    ) -> (Arc<Self>, Capture) {
        let kind = match is_camera {
            true => ShareKind::Camera,
            false => ShareKind::Screen,
        };
        let (film, mut capture) = Capture::new(kind, has_sound);
        capture.keep(Stop(source));
        (Arc::new(Self(Mutex::new(Some(film)))), capture)
    }

    fn film(&self, with: impl FnOnce(&Film) -> bool) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(with)
    }
}

/// # Safety
/// So many bytes have to be there, and stay as they are, for as long as the
/// result is used.
unsafe fn bytes<'a>(address: u64, length: u64) -> Option<&'a [u8]> {
    let (address, length) = (
        usize::try_from(address).ok()?,
        usize::try_from(length).ok()?,
    );
    let is_possible = address != 0 && isize::try_from(length).is_ok();
    is_possible.then(|| unsafe { slice::from_raw_parts(address as *const u8, length) })
}

/// `None` if something is missing. An odd row or column at the end is left out.
fn assemble(planes: &[(&[u8], usize, usize)], size: (usize, usize)) -> Option<Picture> {
    let (width, height) = (size.0 & !1, size.1 & !1);
    let [y, u, v] = planes else {
        return None;
    };
    if width == 0 || height == 0 {
        return None;
    }
    let mut picture = Picture::default();
    picture.resize(width, height);
    let half = width / 2;
    for (out, across, plane) in [
        (&mut picture.y, width, y),
        (&mut picture.u, half, u),
        (&mut picture.v, half, v),
    ] {
        let (bytes, stride, step) = *plane;
        for (row, out) in out.chunks_exact_mut(across).enumerate() {
            let line = bytes.get(row.checked_mul(stride)?..)?;
            if step == 1 {
                out.copy_from_slice(line.get(..across)?);
                continue;
            }
            line.get(step.checked_mul(across - 1)?)?;
            for (out, it) in out.iter_mut().zip(line.iter().step_by(step.max(1))) {
                *out = *it;
            }
        }
    }
    Some(picture)
}

/// One picture of something that is shared.
#[derive(uniffi::Object)]
pub struct Still(pub(crate) Arc<Image>);

#[uniffi::export]
impl Still {
    pub fn width(&self) -> u32 {
        self.0.width as u32
    }

    pub fn height(&self) -> u32 {
        self.0.height as u32
    }

    /// Where its pixels are for as long as this exists: four bytes each, in the
    /// order of [`ShareFilm::show`], with nothing between the rows.
    pub fn address(&self) -> u64 {
        self.0.pixels.as_ptr() as u64
    }

    pub fn length(&self) -> u64 {
        self.0.pixels.len() as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// How large to capture a screen of this size.
#[uniffi::export]
pub fn share_size(width: u32, height: u32) -> Size {
    let (width, height) = fit_full((width.max(2) as usize, height.max(2) as usize));
    Size {
        width: width as u32,
        height: height as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planes_become_pictures() {
        // Two rows of padding bytes, and colors that take turns.
        let y = [1, 2, 3, 4, 0, 5, 6, 7, 8];
        let colors = [10, 20, 11, 21];
        let planes = [(&y[..], 5, 1), (&colors[..], 4, 2), (&colors[1..], 4, 2)];
        let picture = assemble(&planes, (4, 2)).unwrap();
        assert_eq!(picture.y, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!((picture.u, picture.v), (vec![10, 11], vec![20, 21]));
        assert!(assemble(&planes, (4, 4)).is_none());
        assert!(assemble(&planes, (6, 2)).is_none());
        assert!(assemble(&planes[..2], (4, 2)).is_none());
    }

    #[test]
    fn upright_screens_stay_sharp() {
        let size = share_size(1080, 2400);
        assert_eq!((size.width, size.height), (864, 1920));
        let size = share_size(2400, 1080);
        assert_eq!((size.width, size.height), (1920, 864));
    }
}
