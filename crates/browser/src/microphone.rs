use js_sys::{Array, Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, MediaDeviceInfo, MediaDeviceKind, MediaDevices, MediaStream,
    MediaStreamConstraints, MediaStreamTrack,
};

use crate::voice_meter::VoiceMeter;
use crate::{describe, window};

/// An open microphone. Dropping it closes the device, which also clears the
/// browser's recording indicator.
pub struct Microphone {
    stream: MediaStream,
    meter: Option<VoiceMeter>,
}

impl Microphone {
    /// Opens a microphone, asking for permission. An empty `device` is the
    /// default one.
    pub async fn open(device: &str, context: Option<&AudioContext>) -> Result<Self, String> {
        let devices = devices()?;
        let wanted = constraints(device).map_err(describe)?;
        let request = devices.get_user_media_with_constraints(&wanted);
        let stream = JsFuture::from(request.map_err(describe)?).await;
        let stream: MediaStream = stream.map_err(describe)?.unchecked_into();
        Ok(Self {
            meter: VoiceMeter::new(context, &stream),
            stream,
        })
    }

    pub fn track(&self) -> Option<MediaStreamTrack> {
        self.stream.get_audio_tracks().get(0).dyn_into().ok()
    }

    pub fn is_speaking(&mut self) -> bool {
        self.meter.as_mut().is_some_and(VoiceMeter::is_speaking)
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        if let Some(track) = self.track() {
            track.stop();
        }
    }
}

fn devices() -> Result<MediaDevices, String> {
    let devices = window().navigator().media_devices().ok();
    // Browsers hide it from pages that are not secure.
    let devices = devices.filter(|devices| !devices.is_undefined());
    devices.ok_or_else(|| "the microphone needs https or localhost".into())
}

fn constraints(device_id: &str) -> Result<MediaStreamConstraints, JsValue> {
    let audio = Object::new();
    Reflect::set(&audio, &"echoCancellation".into(), &true.into())?;
    Reflect::set(&audio, &"noiseSuppression".into(), &true.into())?;
    if !device_id.is_empty() {
        let device = Object::new();
        Reflect::set(&device, &"exact".into(), &device_id.into())?;
        Reflect::set(&audio, &"deviceId".into(), &device)?;
    }
    let constraints = MediaStreamConstraints::new();
    constraints.set_audio(&audio);
    Ok(constraints)
}

/// The names and ids of all microphones. Browsers reveal them only after
/// giving permission to use one.
pub async fn list() -> Result<Vec<(String, String)>, JsValue> {
    let devices = JsFuture::from(devices()?.enumerate_devices()?).await?;
    let devices = Array::from(&devices).into_iter();
    let microphones = devices
        .map(|device| device.unchecked_into::<MediaDeviceInfo>())
        .filter(|device| device.kind() == MediaDeviceKind::Audioinput)
        .map(|device| (device.label(), device.device_id()))
        .filter(|(_, id)| !id.is_empty());
    Ok(microphones.collect())
}
