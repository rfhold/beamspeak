//! Speech recognition by the phone itself.

use std::sync::Arc;

use anyhow::Result;
use beamspeak_native::{Recognizer, Utterance};

use crate::Problem;

/// Turns what the user says into text, without sending it anywhere. Called on a
/// thread of its own, so these may take a while.
#[uniffi::export(with_foreign)]
pub trait Speech: Send + Sync {
    /// Gets ready for the next utterance.
    fn begin(&self) -> Result<(), Problem>;
    /// Takes the next samples, 16 kHz mono. Returns the whole text so far if it
    /// changed.
    fn hear(&self, samples: Vec<f32>) -> Result<Option<String>, Problem>;
    /// Returns the final text.
    fn finish(&self) -> Result<String, Problem>;
    /// Forgets the utterance.
    fn cancel(&self);
}

pub struct PhoneRecognizer(pub Arc<dyn Speech>);

struct Said<'a> {
    speech: &'a dyn Speech,
    finished: bool,
}

impl Recognizer for PhoneRecognizer {
    fn begin(&mut self) -> Result<Box<dyn Utterance + '_>> {
        self.0.begin()?;
        Ok(Box::new(Said {
            speech: &*self.0,
            finished: false,
        }))
    }
}

impl Utterance for Said<'_> {
    fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        Ok(self.speech.hear(pcm.to_vec())?)
    }

    fn finish(mut self: Box<Self>) -> Result<String> {
        let text = self.speech.finish()?;
        self.finished = true;
        Ok(text)
    }
}

impl Drop for Said<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.speech.cancel();
        }
    }
}
