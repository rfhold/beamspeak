use crate::Engine;
use beamspeak_core::Client;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(raw_module = "./captions.js")]
extern "C" {
    fn supported() -> bool;
    fn listening(capture: u64) -> bool;
    fn transcribe(capture: u64, report: JsValue);
    pub(crate) fn abort();
}

pub fn stop(engine: &Engine) {
    abort();
    if engine.voice.borrow().captioning {
        engine.update(|client| client.set_captions(false));
    }
}

pub(crate) fn follow(client: &mut Client, default_device: bool) {
    if client.state().captioning
        && (!ready(client.voice(), default_device) || !listening(client.capture_id()))
    {
        abort();
        client.set_captions(false);
    }
}

fn ready(voice: &beamspeak_core::State, default_device: bool) -> bool {
    voice.in_voice
        && !voice.muted
        && voice.is_online()
        && voice.audio == "microphone live"
        && default_device
}

pub fn available(engine: &Engine) -> bool {
    ready(&engine.voice.borrow(), engine.default_microphone()) && supported()
}

pub fn toggle(engine: &Engine) {
    if engine.voice.borrow().captioning {
        return stop(engine);
    }
    if !available(engine) {
        return;
    }
    let remote = engine.remote();
    engine.update(|client| {
        client.set_captions(true);
        let id = client.capture_id();
        let report = Closure::<dyn Fn(String, bool)>::new(move |text: String, done| {
            remote.update(|client| {
                if id == client.capture_id() {
                    if text.is_empty() {
                        client.caption_failed("on-device recognition unavailable");
                    } else {
                        client.caption(&text, done);
                    }
                }
            });
        });
        transcribe(id, report.into_js_value());
    });
}
