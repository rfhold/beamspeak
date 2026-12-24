//! Speech recognition in this program, with a model from a file.

use std::path::PathBuf;

use anyhow::{Context, Result};
use transcribe_cpp::{Model, RunOptions, Session, Stream, StreamOptions};

use crate::captions::{Recognizer, Utterance};

/// Uses a GGUF model that transcribe.cpp supports. Models that can stream give
/// text while the user talks, others afterwards.
pub struct SpeechModel {
    path: PathBuf,
    /// Loaded when first needed.
    session: Option<Session>,
}

impl SpeechModel {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            session: None,
        }
    }

    fn load(&self) -> Result<Session> {
        // It would print a page of details.
        transcribe_cpp::disable_logging();
        let session = Model::load(&self.path).and_then(|model| model.session());
        session.with_context(|| format!("cannot use {}", self.path.display()))
    }
}

impl Recognizer for SpeechModel {
    fn begin(&mut self) -> Result<Box<dyn Utterance + '_>> {
        if self.session.is_none() {
            self.session = Some(self.load()?);
        }
        let session = self.session.as_mut().context("not loaded")?;
        if session.model().capabilities()?.supports_streaming {
            let stream = session.stream(&RunOptions::default(), &StreamOptions::default())?;
            return Ok(Box::new(stream));
        }
        let pcm = Vec::new();
        Ok(Box::new(Whole { session, pcm }))
    }
}

impl Utterance for Stream<'_> {
    fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        let update = self.feed(pcm)?;
        let changed = update.committed_changed || update.tentative_changed;
        Ok(changed.then(|| written(self)))
    }

    fn finish(mut self: Box<Self>) -> Result<String> {
        self.finalize()?;
        Ok(written(&self))
    }
}

fn written(stream: &Stream) -> String {
    let text = stream.text();
    format!("{}{}", text.committed, text.tentative)
        .trim()
        .into()
}

/// For models that need everything at once.
struct Whole<'a> {
    session: &'a mut Session,
    pcm: Vec<f32>,
}

impl Utterance for Whole<'_> {
    fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        self.pcm.extend_from_slice(pcm);
        Ok(None)
    }

    fn finish(self: Box<Self>) -> Result<String> {
        let transcript = self.session.run(&self.pcm, &RunOptions::default())?;
        Ok(transcript.text.trim().into())
    }
}
