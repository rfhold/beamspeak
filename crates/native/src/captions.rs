//! The caption thread: turns what the user says into text.
//!
//! It is apart from the audio thread, so that slow recognition never holds up
//! voice.

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::Result;
use beamspeak_voice::resample::Downsampler;
use beamspeak_voice::{FRAME, MonoFrame};

/// Turns speech into text. Used on a thread of its own, so it may block.
pub trait Recognizer: Send {
    fn begin(&mut self) -> Result<Box<dyn Utterance + '_>>;
}

/// Something being said. Dropping it unfinished discards it.
pub trait Utterance {
    /// Takes the next samples, 16 kHz mono. Returns the whole text so far if
    /// it changed.
    fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>>;
    /// Returns the final text.
    fn finish(self: Box<Self>) -> Result<String>;
}

/// A frame from the microphone, and whether the user is talking.
pub struct Heard {
    pub capture: u64,
    pub frame: MonoFrame,
    pub talking: bool,
}

pub enum Caption {
    /// The whole text of the current utterance, and whether that is final.
    Text {
        capture: u64,
        text: String,
        done: bool,
    },
    Failed(String),
}

/// Frames that may wait for the recognizer: 10 seconds. More are lost.
pub const QUEUE: usize = 500;
/// Voice detection notices speech only once it is loud, so utterances begin
/// this many frames earlier.
const LEAD: usize = 10;
/// Samples to recognize at once: 160 ms.
const BATCH: usize = 2560;
/// Silence that ends an utterance.
const PAUSE: Duration = Duration::from_millis(800);
/// An utterance this long ends at the next breath.
const LONG: Duration = Duration::from_secs(12);
/// Or here, if there is none.
const LONGEST: Duration = Duration::from_secs(24);
const RETRY_INTERVAL: Duration = Duration::from_secs(3);

pub struct CaptionThread {
    pub recognizer: Box<dyn Recognizer>,
    pub heard: Receiver<Heard>,
    pub report: Box<dyn Fn(Caption) + Send>,
}

impl CaptionThread {
    /// Runs until the sender of `heard` is gone.
    pub fn run(mut self) {
        let mut lead = VecDeque::with_capacity(LEAD + 1);
        let mut failed_at: Option<Instant> = None;
        let mut next = None;
        let mut previous = None;
        while let Some(Heard {
            capture,
            frame,
            talking,
        }) = next.take().or_else(|| self.heard.recv().ok())
        {
            if previous.replace(capture) != Some(capture) {
                lead.clear();
            }
            lead.push_back(frame);
            if lead.len() > LEAD {
                lead.pop_front();
            }
            if !talking || failed_at.is_some_and(|at| at.elapsed() < RETRY_INTERVAL) {
                continue;
            }
            match self.transcribe(capture, lead.drain(..), &mut next) {
                Ok(ControlFlow::Continue(())) => failed_at = None,
                Ok(ControlFlow::Break(())) => return,
                Err(err) => {
                    failed_at = Some(Instant::now());
                    (self.report)(Caption::Failed(format!("{err:#}")));
                }
            }
        }
    }

    /// Follows one utterance to its end, or breaks if nobody wants it anymore.
    fn transcribe(
        &mut self,
        capture: u64,
        lead: impl Iterator<Item = MonoFrame>,
        next: &mut Option<Heard>,
    ) -> Result<ControlFlow<()>> {
        let mut utterance = self.recognizer.begin()?;
        let mut downsampler = Downsampler::default();
        let mut pcm = Vec::with_capacity(2 * BATCH);
        lead.for_each(|frame| downsampler.push(&frame, &mut pcm));

        let (mut length, mut silence) = (Duration::ZERO, Duration::ZERO);
        while silence < PAUSE && length < LONGEST && (length < LONG || silence.is_zero()) {
            match self.heard.recv_timeout(PAUSE) {
                Ok(heard) if heard.capture != capture => {
                    // Cancel the old utterance. The next frame starts a fresh one.
                    *next = Some(heard);
                    return Ok(ControlFlow::Continue(()));
                }
                Ok(Heard { frame, talking, .. }) => {
                    length += FRAME;
                    silence = if talking {
                        Duration::ZERO
                    } else {
                        silence + FRAME
                    };
                    downsampler.push(&frame, &mut pcm);
                }
                // The microphone is off.
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Ok(ControlFlow::Break(())),
            }
            if pcm.len() >= BATCH {
                if let Some(text) = utterance.hear(&pcm)? {
                    (self.report)(Caption::Text {
                        capture,
                        text,
                        done: false,
                    });
                }
                pcm.clear();
            }
        }
        if !pcm.is_empty() {
            utterance.hear(&pcm)?;
        }
        let text = utterance.finish()?;
        (self.report)(Caption::Text {
            capture,
            text,
            done: true,
        });
        Ok(ControlFlow::Continue(()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, sync_channel};

    use anyhow::bail;
    use beamspeak_voice::FRAME_SAMPLES;

    use super::*;

    /// "Recognizes" how many samples there were.
    #[derive(Default)]
    struct Counter {
        broken: bool,
    }

    struct Count(usize);

    impl Recognizer for Counter {
        fn begin(&mut self) -> Result<Box<dyn Utterance + '_>> {
            if std::mem::take(&mut self.broken) {
                bail!("not today");
            }
            Ok(Box::new(Count(0)))
        }
    }

    impl Utterance for Count {
        fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>> {
            self.0 += pcm.len();
            Ok(Some(self.0.to_string()))
        }

        fn finish(self: Box<Self>) -> Result<String> {
            Ok(self.0.to_string())
        }
    }

    /// Runs through frames that are `true` where the user is talking.
    fn captions(recognizer: Counter, talking: impl Iterator<Item = bool>) -> Vec<Caption> {
        routed(recognizer, talking.map(|talking| (0, talking)))
    }

    fn routed(recognizer: Counter, frames: impl Iterator<Item = (u64, bool)>) -> Vec<Caption> {
        let (sender, heard) = sync_channel(10_000);
        for (capture, talking) in frames {
            let frame = [0.0; FRAME_SAMPLES];
            sender
                .send(Heard {
                    capture,
                    frame,
                    talking,
                })
                .unwrap();
        }
        drop(sender);
        let (report, reports) = channel();
        let thread = CaptionThread {
            recognizer: Box::new(recognizer),
            heard,
            report: Box::new(move |caption| report.send(caption).unwrap()),
        };
        thread.run();
        reports.into_iter().collect()
    }

    fn frames(seconds: f32, talking: bool) -> impl Iterator<Item = bool> {
        std::iter::repeat_n(talking, (seconds / FRAME.as_secs_f32()).round() as usize)
    }

    fn finals(captions: &[Caption]) -> Vec<f32> {
        let seconds = |caption: &Caption| match caption {
            Caption::Text {
                text, done: true, ..
            } => Some(text.parse::<f32>().unwrap() / 16_000.0),
            _ => None,
        };
        captions.iter().filter_map(seconds).collect()
    }

    #[test]
    fn changes_of_recipient_separate_captions_and_lead_in() {
        let speech = frames(1.0, true)
            .map(|talking| (1, talking))
            .chain(frames(0.1, false).map(|talking| (2, talking)))
            .chain(
                frames(1.0, true)
                    .chain(frames(1.0, false))
                    .map(|talking| (3, talking)),
            );
        let captions = routed(Counter::default(), speech);
        assert!(matches!(
            captions.first(),
            Some(Caption::Text {
                capture: 1,
                done: false,
                ..
            })
        ));
        assert!(matches!(
            captions.last(),
            Some(Caption::Text {
                capture: 3,
                done: true,
                ..
            })
        ));
        let lengths = finals(&captions);
        assert_eq!(lengths.len(), 1);
        assert!((lengths[0] - 1.8).abs() < 0.03, "{lengths:?}");
    }

    #[test]
    fn pauses_separate_utterances() {
        let speech = frames(1.0, false)
            .chain(frames(2.0, true))
            .chain(frames(0.4, false))
            .chain(frames(1.0, true))
            .chain(frames(3.0, false))
            .chain(frames(1.0, true))
            .chain(frames(1.0, false));
        let captions = captions(Counter::default(), speech);
        // With a little from before, and the pause after.
        let lengths = finals(&captions);
        assert_eq!(lengths.len(), 2);
        assert!(
            (lengths[0] - (0.18 + 3.4 + 0.8)).abs() < 0.03,
            "{lengths:?}"
        );
        assert!(
            (lengths[1] - (0.18 + 1.0 + 0.8)).abs() < 0.03,
            "{lengths:?}"
        );
        assert!(captions.len() > 20, "text grows while talking");
    }

    #[test]
    fn long_speech_is_split() {
        let breath = || frames(0.1, false);
        let speech = frames(13.0, true)
            .chain(breath())
            .chain(frames(30.0, true))
            .chain(frames(1.0, false));
        let lengths = finals(&captions(Counter::default(), speech));
        assert_eq!(lengths.len(), 3);
        assert!((lengths[0] - 13.0).abs() < 0.1, "{lengths:?}");
        assert!((lengths[1] - 24.0).abs() < 0.3, "{lengths:?}");
    }

    #[test]
    fn failures_are_reported_and_not_repeated_at_once() {
        let speech = frames(2.0, true).chain(frames(1.0, false));
        let captions = captions(Counter { broken: true }, speech);
        assert!(matches!(&captions[..], [Caption::Failed(why)] if why == "not today"));
    }
}
