//! The audio thread: microphone to packets, and mixed voices to speakers.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use beamspeak_core::Sound;
use beamspeak_voice::codec::Encoder;
use beamspeak_voice::mixer::Mixer;
use beamspeak_voice::vad::VoiceGate;
use beamspeak_voice::{FRAME_SAMPLES, MonoFrame, SAMPLE_RATE, StereoFrame};

use crate::captions::Heard;

/// Where sound comes from and goes to.
pub trait Audio: Send {
    fn microphone(&self) -> Result<Box<dyn Microphone>>;
    /// Discard any open stream and partial frames when the input changes.
    fn microphone_changed(&mut self) -> bool {
        false
    }
    fn speaker(&self) -> Result<Box<dyn Speaker>>;
}

/// An open microphone. Dropping it closes the device.
pub trait Microphone {
    /// The next frame, if one has been recorded. Fails if the device is gone.
    fn read(&mut self) -> Result<Option<MonoFrame>>;
}

/// An open output device. Dropping it closes the device.
pub trait Speaker {
    /// Whether to play another frame now. The device's own clock decides, so
    /// playback neither runs dry nor falls behind.
    fn wants_frame(&mut self) -> Result<bool>;
    fn play(&mut self, frame: &StereoFrame);
}

const POLL_INTERVAL: Duration = Duration::from_millis(3);
const REOPEN_INTERVAL: Duration = Duration::from_secs(2);
/// Frames for which the gate stays open after speech.
const GATE_HOLD: u32 = 15;

/// Devices are open only in voice or for the sound of a call, and the
/// microphone only while unmuted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wanted {
    pub capture: u64,
    pub in_voice: bool,
    pub muted: bool,
    pub captions: bool,
    /// Of a call. Outside of voice too.
    pub sound: Option<Sound>,
}

pub enum AudioEvent {
    /// Encoded speech to transmit.
    Packet { capture: u64, data: Arc<[u8]> },
    /// Who is talking changed: the user, or any of these voices.
    Speaking { me: bool, sources: BTreeSet<u64> },
    /// What the devices are doing changed.
    Status(String),
}

pub struct AudioThread {
    pub audio: Box<dyn Audio>,
    pub gate_db: f32,
    pub mixer: Arc<Mutex<Mixer>>,
    pub wanted: Receiver<Wanted>,
    /// Where to send the microphone for captions.
    pub captions: Option<SyncSender<Heard>>,
    pub report: Box<dyn Fn(AudioEvent) + Send>,
}

// A stream owns both partial samples and Opus redundancy from earlier frames.
struct Capture {
    input: Box<dyn Microphone>,
    encoder: Encoder,
    gate: VoiceGate,
}

impl AudioThread {
    /// Runs until the sender of `wanted` is gone.
    pub fn run(mut self) {
        let mut wanted = self.wanted.recv().ok();
        while let Some(now) = wanted {
            wanted = if now.in_voice {
                self.talk(now)
            } else if now.sound.is_some() {
                self.ring(now)
            } else {
                self.wanted.recv().ok()
            };
        }
    }

    /// Plays the sound of a call. Returns what is wanted instead, or `None` if
    /// the sender is gone.
    fn ring(&mut self, mut wanted: Wanted) -> Option<Wanted> {
        let mut speaker = Device::closed();
        let mut chime = Chime::default();
        loop {
            speaker.with(
                || self.audio.speaker(),
                |speaker| {
                    while speaker.wants_frame()? {
                        let mut frame = [0.; FRAME_SAMPLES * 2];
                        chime.mix(wanted.sound, &mut frame);
                        speaker.play(&frame);
                    }
                    Ok(())
                },
            );
            match self.wanted.recv_timeout(POLL_INTERVAL) {
                Ok(latest) if latest.in_voice || latest.sound.is_none() => return Some(latest),
                Ok(latest) => wanted = latest,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// The same for voice, until the user leaves it.
    fn talk(&mut self, mut wanted: Wanted) -> Option<Wanted> {
        let mut chime = Chime::default();
        let mut microphone = Device::closed();
        let mut speaker = Device::closed();
        let mut talking = false;
        let mut reported = (false, BTreeSet::new());
        let mut reported_status = String::new();
        loop {
            let previous = wanted.capture;
            match self.wanted.recv_timeout(POLL_INTERVAL) {
                Ok(latest) if !latest.in_voice => return Some(latest),
                Ok(latest) => wanted = latest,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }

            if wanted.muted || previous != wanted.capture || self.audio.microphone_changed() {
                microphone = Device::closed();
                talking = false;
            }
            if !wanted.muted {
                microphone.with(
                    || {
                        Ok(Box::new(Capture {
                            input: self.audio.microphone()?,
                            encoder: Encoder::new()?,
                            gate: VoiceGate::new(self.gate_db, GATE_HOLD),
                        }))
                    },
                    |stream| {
                        while let Some(frame) = stream.input.read()? {
                            talking = stream.gate.open(&frame);
                            if talking {
                                let packet = stream.encoder.encode(&frame)?;
                                (self.report)(AudioEvent::Packet {
                                    capture: wanted.capture,
                                    data: packet.into(),
                                });
                            }
                            if let Some(captions) =
                                self.captions.as_ref().filter(|_| wanted.captions)
                            {
                                // Better to lose words than to hold up voice.
                                let _ = captions.try_send(Heard {
                                    capture: wanted.capture,
                                    frame,
                                    talking,
                                });
                            }
                        }
                        Ok(())
                    },
                );
                talking &= microphone.error.is_none();
            }
            speaker.with(
                || self.audio.speaker(),
                |speaker| {
                    while speaker.wants_frame()? {
                        let mut frame = self.mixer.lock().unwrap().mix();
                        chime.mix(wanted.sound, &mut frame);
                        speaker.play(&frame);
                    }
                    Ok(())
                },
            );

            let speaking = (talking, self.mixer.lock().unwrap().speaking());
            if speaking != reported {
                reported = speaking.clone();
                let (me, sources) = speaking;
                (self.report)(AudioEvent::Speaking { me, sources });
            }
            let status = match (&speaker.error, &microphone.error) {
                (Some(error), _) => format!("no sound: {error}"),
                (None, Some(error)) => format!("listening only: {error}"),
                (None, None) if wanted.muted => "muted".into(),
                (None, None) => "microphone live".into(),
            };
            if status != reported_status {
                reported_status.clone_from(&status);
                (self.report)(AudioEvent::Status(status));
            }
        }
    }
}

/// Adds the sound of a call to what is played.
#[derive(Default)]
struct Chime {
    sound: Option<Sound>,
    /// How many samples of it were played.
    played: usize,
}

impl Chime {
    fn mix(&mut self, wanted: Option<Sound>, frame: &mut StereoFrame) {
        if self.sound != wanted {
            (self.sound, self.played) = (wanted, 0);
        }
        let Some(sound) = wanted else {
            return;
        };
        let rate = SAMPLE_RATE as f32;
        for both in frame.as_chunks_mut::<2>().0 {
            let sample = sound.sample(self.played as f32 / rate);
            both.iter_mut()
                .for_each(|it| *it = (*it + sample).clamp(-1., 1.));
            self.played = (self.played + 1) % (sound.period() * rate) as usize;
        }
    }
}

/// A device that is reopened from time to time if it fails.
struct Device<T: ?Sized> {
    open: Option<Box<T>>,
    error: Option<String>,
    failed_at: Option<Instant>,
}

impl<T: ?Sized> Device<T> {
    fn closed() -> Self {
        Self {
            open: None,
            error: None,
            failed_at: None,
        }
    }

    /// Uses the device, opening it first if need be.
    fn with(
        &mut self,
        open: impl FnOnce() -> Result<Box<T>>,
        work: impl FnOnce(&mut T) -> Result<()>,
    ) {
        if self
            .failed_at
            .is_some_and(|at| at.elapsed() < REOPEN_INTERVAL)
        {
            return;
        }
        let result = match &mut self.open {
            Some(device) => work(device),
            None => open().and_then(|device| work(self.open.insert(device))),
        };
        match result {
            Ok(()) => (self.error, self.failed_at) = (None, None),
            Err(err) => {
                *self = Self {
                    open: None,
                    error: Some(format!("{err:#}")),
                    failed_at: Some(Instant::now()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::ToneAudio;
    use beamspeak_voice::tone;
    use std::sync::mpsc;

    type Samples = Arc<Mutex<Vec<f32>>>;
    struct Input(Samples);
    struct TestAudio(mpsc::Sender<Samples>);

    impl Audio for TestAudio {
        fn microphone(&self) -> Result<Box<dyn Microphone>> {
            let samples = Samples::default();
            self.0.send(samples.clone()).unwrap();
            Ok(Box::new(Input(samples)))
        }

        fn speaker(&self) -> Result<Box<dyn Speaker>> {
            ToneAudio::new(0.0).0.speaker()
        }
    }

    impl Microphone for Input {
        fn read(&mut self) -> Result<Option<MonoFrame>> {
            let mut samples = self.0.lock().unwrap();
            if samples.len() < FRAME_SAMPLES {
                return Ok(None);
            }
            let frame = samples[..FRAME_SAMPLES].try_into().unwrap();
            samples.drain(..FRAME_SAMPLES);
            Ok(Some(frame))
        }
    }

    struct Recorder(mpsc::Sender<StereoFrame>, usize);
    struct Room(mpsc::Sender<StereoFrame>);

    impl Audio for Room {
        fn microphone(&self) -> Result<Box<dyn Microphone>> {
            anyhow::bail!("nobody talks")
        }

        fn speaker(&self) -> Result<Box<dyn Speaker>> {
            Ok(Box::new(Recorder(self.0.clone(), 3)))
        }
    }

    impl Speaker for Recorder {
        fn wants_frame(&mut self) -> Result<bool> {
            Ok(self.1 > 0)
        }

        fn play(&mut self, frame: &StereoFrame) {
            self.1 -= 1;
            self.0.send(*frame).unwrap();
        }
    }

    #[test]
    fn calls_sound_in_and_out_of_voice() {
        let (played, frames) = mpsc::channel();
        let (send, wanted) = mpsc::channel();
        let audio = AudioThread {
            audio: Box::new(Room(played)),
            gate_db: VoiceGate::DEFAULT_DB,
            mixer: Arc::default(),
            wanted,
            captions: None,
            report: Box::new(|_| ()),
        };
        let thread = std::thread::spawn(move || audio.run());
        let quiet = Wanted {
            capture: 0,
            in_voice: false,
            muted: true,
            captions: false,
            sound: None,
        };
        send.send(quiet).unwrap();
        for (in_voice, sound) in [
            (false, Some(Sound::Ring)),
            (true, Some(Sound::Calling)),
            (true, None),
        ] {
            // A new device each time, so that the frames are told apart.
            send.send(quiet).unwrap();
            let wanted = Wanted {
                in_voice,
                sound,
                ..quiet
            };
            send.send(wanted).unwrap();
            for _ in 0..3 {
                let frame = frames.recv_timeout(Duration::from_secs(3)).unwrap();
                let is_loud = frame.iter().any(|it| it.abs() > 0.03);
                assert_eq!(is_loud, sound.is_some(), "{in_voice} {sound:?}");
            }
        }
        drop(send);
        thread.join().unwrap();
        assert!(frames.try_recv().is_err());
    }

    #[test]
    fn changing_destinations_discards_partial_samples_and_encoder_history() {
        let (open, inputs) = mpsc::channel();
        let (send, wanted) = mpsc::channel();
        let (packets, received) = mpsc::channel();
        let (captions, heard) = mpsc::sync_channel(4);
        let audio = AudioThread {
            audio: Box::new(TestAudio(open)),
            gate_db: VoiceGate::DEFAULT_DB,
            mixer: Arc::default(),
            wanted,
            captions: Some(captions),
            report: Box::new(move |event| {
                if let AudioEvent::Packet { capture, data } = event {
                    packets.send((capture, data)).unwrap();
                }
            }),
        };
        let thread = std::thread::spawn(move || audio.run());
        let wait = Duration::from_secs(3);
        let route = |capture| Wanted {
            capture,
            in_voice: true,
            muted: false,
            captions: true,
            sound: None,
        };
        send.send(route(1)).unwrap();
        let old = inputs.recv_timeout(wait).unwrap();
        let first = tone::frame(0, 440.0, 0.3);
        old.lock()
            .unwrap()
            .extend(first.iter().chain(&first[..FRAME_SAMPLES / 2]));
        assert_eq!(received.recv_timeout(wait).unwrap().0, 1);
        assert_eq!(heard.recv_timeout(wait).unwrap().frame, first);
        send.send(route(2)).unwrap();
        let new = inputs.recv_timeout(wait).unwrap();
        old.lock().unwrap().extend(&first[FRAME_SAMPLES / 2..]);
        let next = tone::frame(0, 700.0, 0.3);
        new.lock().unwrap().extend(next);
        let (capture, packet) = received.recv_timeout(wait).unwrap();
        assert_eq!(capture, 2);
        assert_eq!(
            packet.as_ref(),
            Encoder::new().unwrap().encode(&next).unwrap()
        );
        assert_eq!(heard.recv_timeout(wait).unwrap().frame, next);
        drop(send);
        thread.join().unwrap();
    }
}
