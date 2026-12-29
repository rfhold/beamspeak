//! Screens come from ScreenCaptureKit and cameras from AVFoundation.

mod camera;
mod screen;

use std::slice;
use std::sync::Mutex;

use beamspeak_native::{Film, Order};
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};

pub use camera::camera;
pub use screen::screen;

/// Gone once the source has ended.
type Showing = Mutex<Option<Film>>;

/// What is only used from the main thread, or from any without harm.
struct Moved<T: 'static>(Option<T>);

// SAFETY: It is not used elsewhere, and dropped on the main thread.
unsafe impl<T> Send for Moved<T> {}

impl<T> Drop for Moved<T> {
    fn drop(&mut self) {
        if let Some(it) = self.0.take() {
            let it = Self(Some(it));
            DispatchQueue::main().exec_async(move || {
                let mut it = it;
                drop(it.0.take());
            });
        }
    }
}

fn queue() -> DispatchRetained<DispatchQueue> {
    DispatchQueue::new("io.beamspeak.capture", DispatchQueueAttr::SERIAL)
}

/// Shows the part of this that begins at `x` and `y`, or all of it.
fn show(film: &Film, sample: &CMSampleBuffer, part: Option<[usize; 4]>) {
    // SAFETY: The system calls with a valid sample, whose picture is as we
    // asked for: 32 bits a pixel in one piece. It stays locked while we read.
    unsafe {
        let Some(pixels) = sample.image_buffer() else {
            return;
        };
        if CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return;
        }
        let (width, height) = (
            CVPixelBufferGetWidth(&pixels),
            CVPixelBufferGetHeight(&pixels),
        );
        let stride = CVPixelBufferGetBytesPerRow(&pixels);
        let start = CVPixelBufferGetBaseAddress(&pixels).cast::<u8>();
        if !start.is_null() && stride >= width * 4 {
            let bytes = slice::from_raw_parts(start, stride * height);
            let [x, y, wide, high] = part.unwrap_or([0, 0, width, height]);
            let (wide, high) = (
                wide.min(width.saturating_sub(x)),
                high.min(height.saturating_sub(y)),
            );
            if wide >= 2 && high >= 2 {
                film.show(
                    &bytes[y * stride + x * 4..],
                    stride,
                    (wide, high),
                    Order::Bgra,
                );
            }
        }
        CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly);
    }
}
