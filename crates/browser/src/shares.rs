//! Screens, windows and cameras that people in voice show each other.

use std::collections::BTreeMap;

use beamspeak_core::ShareKind;
use wasm_bindgen::prelude::*;
use web_sys::MediaStream;

use crate::link::LinkEvent;

#[wasm_bindgen(raw_module = "./shares.js")]
extern "C" {
    /// Whether this browser lets pages show a screen or window.
    pub fn can_share_screens() -> bool;
    #[wasm_bindgen(catch)]
    async fn capture_screen() -> Result<MediaStream, JsValue>;
    #[wasm_bindgen(catch)]
    async fn capture_camera() -> Result<MediaStream, JsValue>;
    fn is_screen(stream: &MediaStream) -> bool;
    fn on_ended(stream: &MediaStream, ended: &JsValue);
    fn stop_capture(stream: &MediaStream);

    #[wasm_bindgen(js_name = ShareLink)]
    type Connection;
    #[wasm_bindgen(constructor, catch, js_class = "ShareLink")]
    fn new(report: &JsValue) -> Result<Connection, JsValue>;
    #[wasm_bindgen(method)]
    fn answer(this: &Connection, sdp: &str);
    #[wasm_bindgen(method)]
    fn send(this: &Connection, place: u32, stream: Option<&MediaStream>);
    #[wasm_bindgen(method, catch)]
    fn install(this: &Connection, place: i32, id: u32, key: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn arriving(this: &Connection) -> js_sys::Array;
    #[wasm_bindgen(method)]
    fn close(this: &Connection);
}

/// What can be seen now, for the `srcObject` of a video element.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pictures {
    /// What others share, by [`beamspeak_core::Share::number`].
    pub others: BTreeMap<u32, MediaStream>,
    /// What the user shares, by [`beamspeak_core::Share::place`].
    pub own: BTreeMap<usize, MediaStream>,
}

/// A screen, a window or a camera that the user chose. Dropping it stops it.
pub struct Capture {
    pub kind: ShareKind,
    pub(crate) stream: MediaStream,
}

impl Capture {
    /// Has the user choose a screen or window. Must be called in response to a
    /// click or key. Fails without a reason if they changed their mind.
    pub async fn screen() -> Result<Self, String> {
        let stream = capture_screen().await.map_err(explain)?;
        let kind = match is_screen(&stream) {
            true => ShareKind::Screen,
            false => ShareKind::Window,
        };
        Ok(Self { kind, stream })
    }

    pub async fn camera() -> Result<Self, String> {
        let stream = capture_camera().await.map_err(explain)?;
        let kind = ShareKind::Camera;
        Ok(Self { kind, stream })
    }

    pub(crate) fn has_sound(&self) -> bool {
        self.stream.get_audio_tracks().length() > 0
    }

    /// Calls this when the user ends it with the browser's own controls.
    pub(crate) fn on_ended(&self, ended: impl FnOnce() + 'static) {
        on_ended(&self.stream, &Closure::once_into_js(ended));
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        stop_capture(&self.stream);
    }
}

fn explain(error: JsValue) -> String {
    let name = error.dyn_ref::<js_sys::Error>().map(|it| it.name());
    match name.map(String::from).as_deref() {
        Some("NotAllowedError" | "AbortError") => String::new(),
        Some("NotFoundError") => "There is no camera.".into(),
        Some("NotReadableError") => "Another program may be using it.".into(),
        _ => crate::describe(error),
    }
}

pub(crate) enum ShareEvent {
    Link(LinkEvent),
    /// Other shares arrive now.
    Changed,
}

/// The connection to the relay for them. Dropping it ends it.
pub(crate) struct ShareLink {
    connection: Connection,
    _report: Closure<dyn Fn(String, String)>,
}

impl ShareLink {
    pub fn open(report: impl Fn(ShareEvent) + 'static) -> Result<Self, JsValue> {
        let report = Closure::<dyn Fn(String, String)>::new(move |event: String, sdp| {
            report(match &*event {
                "described" => ShareEvent::Link(LinkEvent::Described(sdp)),
                "connected" => ShareEvent::Link(LinkEvent::Connected),
                "changed" => ShareEvent::Changed,
                _ => ShareEvent::Link(LinkEvent::Failed),
            });
        });
        Ok(Self {
            connection: Connection::new(report.as_ref())?,
            _report: report,
        })
    }

    pub fn answer(&self, sdp: &str) {
        self.connection.answer(sdp);
    }

    /// Sends this in that place, or nothing any more.
    pub fn send(&self, place: usize, capture: Option<&Capture>) {
        let stream = capture.map(|it| &it.stream);
        self.connection.send(place as u32, stream);
    }

    /// `place` is `None` for what others share.
    pub fn install(&self, place: Option<usize>, id: u32, key: &[u8]) -> Result<(), JsValue> {
        let place = place.map_or(-1, |it| it as i32);
        self.connection.install(place, id, key)
    }

    pub fn arriving(&self) -> BTreeMap<u32, MediaStream> {
        let pairs = self.connection.arriving().into_iter();
        let pairs = pairs.filter_map(|pair| {
            let pair: js_sys::Array = pair.dyn_into().ok()?;
            let stream = pair.get(1).dyn_into().ok()?;
            Some((pair.get(0).as_f64()? as u32, stream))
        });
        pairs.collect()
    }
}

impl Drop for ShareLink {
    fn drop(&mut self) {
        self.connection.close();
    }
}
