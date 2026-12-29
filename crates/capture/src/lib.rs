//! Has the user choose a screen or a window in the system's own dialog, or
//! takes their camera, for sharing it.

use beamspeak_native::Capture;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod system;

#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod system;

#[cfg(windows)]
#[path = "windows/mod.rs"]
mod system;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    use super::Capture;

    pub async fn screen() -> Result<Option<Capture>, String> {
        Err("This does not work here yet.".into())
    }

    pub async fn camera() -> Result<Capture, String> {
        Err("This does not work here yet.".into())
    }
}

/// A screen or a window, or nothing if the user changed their mind. Must be
/// called on the main thread.
pub async fn screen() -> Result<Option<Capture>, String> {
    system::screen().await
}

pub async fn camera() -> Result<Capture, String> {
    system::camera().await
}
