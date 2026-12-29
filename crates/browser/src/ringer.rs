//! Plays the sounds of calls.

use beamspeak_core::Sound;
use wasm_bindgen::JsValue;
use web_sys::AudioContext;

#[derive(Default)]
pub struct Ringer {
    /// The browser may refuse to play it.
    playing: Option<(Sound, Option<AudioContext>)>,
}

impl Ringer {
    /// Plays this over and over from now on, or nothing.
    pub fn play(&mut self, sound: Option<Sound>) {
        if self.playing.as_ref().map(|it| it.0) != sound {
            self.stop();
            self.playing = sound.map(|sound| (sound, start(sound).ok()));
        }
    }

    fn stop(&mut self) {
        if let Some((_, Some(context))) = self.playing.take() {
            let _ = context.close();
        }
    }
}

impl Drop for Ringer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The browser repeats it by itself, as timers are slow in the background.
fn start(sound: Sound) -> Result<AudioContext, JsValue> {
    let context = AudioContext::new()?;
    let rate = context.sample_rate();
    let count = (sound.period() * rate) as u32;
    let samples: Vec<_> = (0..count).map(|i| sound.sample(i as f32 / rate)).collect();
    let buffer = context.create_buffer(1, count, rate)?;
    buffer.copy_to_channel(&samples, 0)?;
    let source = context.create_buffer_source()?;
    source.set_buffer(Some(&buffer));
    source.set_loop(true);
    source.connect_with_audio_node(&context.destination())?;
    source.start()?;
    Ok(context)
}
