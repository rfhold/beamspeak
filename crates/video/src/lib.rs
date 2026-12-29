//! Encodes and decodes moving pictures as VP9, for programs that have no
//! browser to do it.

mod picture;

use std::ptr::{NonNull, null};

use anyhow::{Context, Result, ensure};

pub use picture::{Order, Picture, fit};

/// The most that anything here takes, on each side.
pub const MAX_SIDE: usize = 4096;
/// Of the times that go with pictures.
pub const CLOCK: u32 = 90_000;

mod vpx {
    use std::ffi::c_int;

    #[repr(C)]
    pub struct Planes {
        pub planes: [*const u8; 3],
        pub strides: [c_int; 3],
        pub width: c_int,
        pub height: c_int,
    }

    #[repr(C)]
    pub struct Encoder([u8; 0]);
    #[repr(C)]
    pub struct Decoder([u8; 0]);

    unsafe extern "C" {
        pub fn beamspeak_vpx_encoder_new(
            width: c_int,
            height: c_int,
            kbps: c_int,
            threads: c_int,
            is_screen: c_int,
        ) -> *mut Encoder;
        pub fn beamspeak_vpx_encoder_rate(it: *mut Encoder, kbps: c_int) -> c_int;
        pub fn beamspeak_vpx_encode(
            it: *mut Encoder,
            from: *const Planes,
            time: i64,
            length: u32,
            is_key: c_int,
            data: *mut *const u8,
            size: *mut usize,
            was_key: *mut c_int,
        ) -> c_int;
        pub fn beamspeak_vpx_encoder_free(it: *mut Encoder);
        pub fn beamspeak_vpx_decoder_new(threads: c_int) -> *mut Decoder;
        pub fn beamspeak_vpx_decode(
            it: *mut Decoder,
            data: *const u8,
            size: u32,
            to: *mut Planes,
        ) -> c_int;
        pub fn beamspeak_vpx_decoder_free(it: *mut Decoder);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    /// Text and windows, which have to stay sharp.
    Screen,
    Camera,
}

pub struct Encoder {
    it: NonNull<vpx::Encoder>,
    size: (usize, usize),
    last: Option<i64>,
}

// It keeps nothing that belongs to a thread.
unsafe impl Send for Encoder {}

pub struct Encoded<'a> {
    pub data: &'a [u8],
    /// Whether it can be shown without the ones before.
    pub is_key: bool,
}

impl Encoder {
    pub fn new(width: usize, height: usize, kbps: u32, content: Content) -> Result<Self> {
        let fits = |side: usize| (2..=MAX_SIDE).contains(&side) && side.is_multiple_of(2);
        ensure!(
            fits(width) && fits(height),
            "cannot encode {width}x{height}"
        );
        let (threads, screen) = (threads(width * height), content == Content::Screen);
        // SAFETY: Takes only numbers.
        let it = unsafe {
            vpx::beamspeak_vpx_encoder_new(
                width as _,
                height as _,
                kbps as _,
                threads as _,
                screen.into(),
            )
        };
        let it = NonNull::new(it).context("cannot encode video")?;
        let size = (width, height);
        Ok(Self {
            it,
            size,
            last: None,
        })
    }

    pub fn set_rate(&mut self, kbps: u32) -> Result<()> {
        // SAFETY: `it` lives until the drop.
        let failed = unsafe { vpx::beamspeak_vpx_encoder_rate(self.it.as_ptr(), kbps as _) };
        ensure!(failed == 0, "cannot change the rate");
        Ok(())
    }

    /// `time` counts [`CLOCK`], and has to go up. `None` if there is nothing to
    /// send for this one.
    pub fn encode(
        &mut self,
        picture: &Picture,
        time: i64,
        is_key: bool,
    ) -> Result<Option<Encoded<'_>>> {
        ensure!(
            (picture.width, picture.height) == self.size,
            "the size changed"
        );
        let length = self.last.map_or(i64::from(CLOCK / 30), |last| time - last);
        ensure!(length > 0, "time goes backwards");
        self.last = Some(time);
        let planes = vpx::Planes {
            planes: [picture.y.as_ptr(), picture.u.as_ptr(), picture.v.as_ptr()],
            strides: [picture.width, picture.width / 2, picture.width / 2].map(|it| it as _),
            width: picture.width as _,
            height: picture.height as _,
        };
        let (mut data, mut size, mut was_key) = (null(), 0, 0);
        // SAFETY: The planes are as large as a `Picture` always has them.
        let failed = unsafe {
            vpx::beamspeak_vpx_encode(
                self.it.as_ptr(),
                &planes,
                time,
                length as u32,
                is_key.into(),
                &mut data,
                &mut size,
                &mut was_key,
            )
        };
        ensure!(failed == 0, "cannot encode a picture");
        if size == 0 {
            return Ok(None);
        }
        // SAFETY: It lives until the next call, which needs `self` again.
        let data = unsafe { std::slice::from_raw_parts(data, size) };
        let is_key = was_key != 0;
        Ok(Some(Encoded { data, is_key }))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: Nothing uses it after this.
        unsafe { vpx::beamspeak_vpx_encoder_free(self.it.as_ptr()) }
    }
}

pub struct Decoder(NonNull<vpx::Decoder>);

// It keeps nothing that belongs to a thread.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self> {
        // SAFETY: Takes only a number.
        let it = unsafe { vpx::beamspeak_vpx_decoder_new(threads(1920 * 1080) as _) };
        NonNull::new(it).map(Self).context("cannot decode video")
    }

    /// Puts the picture into `into`. `false` if there is none to show. After
    /// an error, only a key frame helps.
    pub fn decode(&mut self, data: &[u8], into: &mut Picture) -> Result<bool> {
        let mut planes = vpx::Planes {
            planes: [null(); 3],
            strides: [0; 3],
            width: 0,
            height: 0,
        };
        let size = u32::try_from(data.len())?;
        // SAFETY: The decoder only reads within `data`.
        let failed =
            unsafe { vpx::beamspeak_vpx_decode(self.0.as_ptr(), data.as_ptr(), size, &mut planes) };
        ensure!(failed == 0, "cannot decode a picture");
        let (width, height) = (planes.width as usize, planes.height as usize);
        if width == 0 {
            return Ok(false);
        }
        ensure!(
            width <= MAX_SIDE && height <= MAX_SIDE,
            "the picture is too large"
        );
        into.resize(width, height);
        let halves = (width.div_ceil(2), height.div_ceil(2));
        let targets = [
            (&mut into.y, (width, height)),
            (&mut into.u, halves),
            (&mut into.v, halves),
        ];
        for ((target, (width, height)), (from, stride)) in targets
            .into_iter()
            .zip(planes.planes.into_iter().zip(planes.strides))
        {
            for (y, row) in target.chunks_exact_mut(width).take(height).enumerate() {
                // SAFETY: libvpx gives planes of this size, with rows `stride`
                // apart, until the next call.
                row.copy_from_slice(unsafe {
                    std::slice::from_raw_parts(from.offset(y as isize * stride as isize), width)
                });
            }
        }
        Ok(true)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: Nothing uses it after this.
        unsafe { vpx::beamspeak_vpx_decoder_free(self.0.as_ptr()) }
    }
}

/// Leaves some for sound and drawing.
fn threads(pixels: usize) -> usize {
    let most = std::thread::available_parallelism().map_or(1, |it| it.get() / 2);
    let useful = if pixels > 1280 * 720 { 4 } else { 2 };
    most.clamp(1, useful)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square that moves over grey stripes.
    fn scene(width: usize, height: usize, at: usize) -> Picture {
        let mut pixels = vec![0; width * height * 4];
        for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % width, i / width);
            let is_in = (at..at + 40).contains(&x) && (20..60).contains(&y);
            let grey = if y / 8 % 2 == 0 { 200 } else { 60 };
            let color = if is_in { [255, 40, 40] } else { [grey; 3] };
            pixel.copy_from_slice(&[color[0], color[1], color[2], 255]);
        }
        let mut picture = Picture::default();
        picture.fill(&pixels, width * 4, width, height, Order::Rgba);
        picture
    }

    fn difference(a: &Picture, b: &Picture) -> f64 {
        let sum: u64 =
            a.y.iter()
                .zip(&b.y)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
        sum as f64 / a.y.len() as f64
    }

    #[test]
    fn what_is_encoded_looks_the_same_afterwards() {
        for content in [Content::Screen, Content::Camera] {
            let mut encoder = Encoder::new(320, 180, 800, content).unwrap();
            let mut decoder = Decoder::new().unwrap();
            let mut seen = Picture::default();
            for i in 0..30 {
                let sent = scene(320, 180, i * 4);
                let encoded = encoder.encode(&sent, i as i64 * 3000, i == 20).unwrap();
                let encoded = encoded.unwrap();
                assert_eq!(encoded.is_key, i == 0 || i == 20);
                assert!(decoder.decode(encoded.data, &mut seen).unwrap());
                assert_eq!((seen.width, seen.height), (320, 180));
                assert!(difference(&sent, &seen) < 8.0, "{content:?} {i}");
            }
        }
    }

    #[test]
    fn nonsense_does_no_harm() {
        let mut decoder = Decoder::new().unwrap();
        let mut seen = Picture::default();
        for size in [0, 1, 7, 900] {
            let noise: Vec<u8> = (0..size).map(|it| (it * 37 % 251) as u8).collect();
            assert!(!decoder.decode(&noise, &mut seen).unwrap_or(false));
        }
        let mut encoder = Encoder::new(64, 64, 100, Content::Camera).unwrap();
        let picture = scene(64, 64, 0);
        let key = encoder.encode(&picture, 1, false).unwrap().unwrap();
        assert!(decoder.decode(key.data, &mut seen).unwrap());

        assert!(
            encoder.encode(&picture, 1, false).is_err(),
            "no time passed"
        );
        assert!(encoder.encode(&scene(32, 32, 0), 9, false).is_err());
        assert!(Encoder::new(0, 64, 100, Content::Camera).is_err());
        assert!(Encoder::new(5000, 64, 100, Content::Camera).is_err());
    }
}
