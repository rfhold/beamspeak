//! Screens come from Windows.Graphics.Capture and cameras from MediaCapture.

mod camera;
mod screen;

use std::sync::Mutex;

use beamspeak_native::Film;

pub use camera::camera;
pub use screen::screen;

/// Gone once the source has ended.
type Showing = Mutex<Option<Film>>;
