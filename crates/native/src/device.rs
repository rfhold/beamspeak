//! System microphones and default speakers.

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use beamspeak_voice::{FRAME_SAMPLES, MonoFrame, SAMPLE_RATE, StereoFrame};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use tokio::sync::watch;

use crate::audio::{Audio, Microphone, Speaker};

/// 10 ms, if the device agrees.
const DEVICE_BUFFER: u32 = 480;
const RECORDED_CAPACITY: usize = FRAME_SAMPLES * 10;
/// Older recordings are skipped beyond this, to keep delay in check.
const RECORDED_BACKLOG: usize = FRAME_SAMPLES * 4;
const PLAYBACK_CAPACITY: usize = FRAME_SAMPLES * 2 * 6;
/// Playback is topped up when less than this is waiting.
const PLAYBACK_RESERVE: usize = FRAME_SAMPLES * 2;

pub struct SystemAudio;

impl SystemAudio {
    /// Opaque device IDs and display names. Does not start a stream.
    pub fn microphones() -> Result<Vec<(String, String)>> {
        Ok(cpal::default_host()
            .input_devices()?
            .filter_map(|device| {
                Some((
                    device.id().ok()?.to_string(),
                    device.description().ok()?.name().to_owned(),
                ))
            })
            .collect())
    }

    /// Send a device ID to change input or `None` to follow the system default.
    pub fn with_microphone(selection: watch::Receiver<Option<String>>) -> Box<dyn Audio> {
        Box::new(SelectedAudio(selection))
    }
}

struct SelectedAudio(watch::Receiver<Option<String>>);

#[test]
fn selecting_an_input_invalidates_only_the_current_stream() {
    let (selection, receiver) = watch::channel(None);
    let mut audio = SystemAudio::with_microphone(receiver);
    assert!(!audio.microphone_changed());
    selection.send_replace(Some("test".into()));
    assert!(audio.microphone_changed());
    assert!(!audio.microphone_changed());
    selection.send_replace(None);
    assert!(audio.microphone_changed());
    assert!(!audio.microphone_changed());
}

impl Audio for SelectedAudio {
    fn microphone_changed(&mut self) -> bool {
        self.0.borrow_and_update().has_changed()
    }

    fn microphone(&self) -> Result<Box<dyn Microphone>> {
        let Some(id) = self.0.borrow().clone() else {
            return SystemAudio.microphone();
        };
        let host = cpal::default_host();
        let device = host
            .device_by_id(&id.parse()?)
            .context("selected microphone unavailable")?;
        record_from(device)
    }

    fn speaker(&self) -> Result<Box<dyn Speaker>> {
        SystemAudio.speaker()
    }
}

impl Audio for SystemAudio {
    fn microphone(&self) -> Result<Box<dyn Microphone>> {
        let device = cpal::default_host().default_input_device();
        record_from(device.context("no microphone")?)
    }

    fn speaker(&self) -> Result<Box<dyn Speaker>> {
        play_to_default()
    }
}

fn record_from(device: cpal::Device) -> Result<Box<dyn Microphone>> {
    let channels = device.default_input_config()?.channels();
    let failure = Failure::default();
    let (samples, stream) = open(channels, |config| {
        let (mut producer, samples) = RingBuffer::new(RECORDED_CAPACITY);
        let record = move |data: &[f32], _: &_| {
            for frame in data.chunks_exact(channels.into()) {
                // A full buffer means nobody is reading; drop the sound.
                let _ = producer.push(frame.iter().sum::<f32>() / f32::from(channels));
            }
        };
        let stream = device.build_input_stream(config, record, failure.handler(), None)?;
        Ok((samples, stream))
    })?;
    Ok(Box::new(SystemMicrophone {
        samples,
        failure,
        _stream: stream,
    }))
}

fn play_to_default() -> Result<Box<dyn Speaker>> {
    let device = cpal::default_host().default_output_device();
    let device = device.context("no speakers")?;
    let channels = device.default_output_config()?.channels();
    let failure = Failure::default();
    let (samples, stream) = open(channels, |config| {
        let (samples, mut consumer) = RingBuffer::new(PLAYBACK_CAPACITY);
        let play = move |data: &mut [f32], _: &_| {
            for frame in data.chunks_exact_mut(channels.into()) {
                play_frame(&mut consumer, frame);
            }
        };
        let stream = device.build_output_stream(config, play, failure.handler(), None)?;
        Ok((samples, stream))
    })?;
    Ok(Box::new(SystemSpeaker {
        samples,
        failure,
        _stream: stream,
    }))
}

/// Starts a stream with a small buffer, or whatever size the device prefers.
fn open<T>(
    channels: u16,
    build: impl Fn(StreamConfig) -> Result<(T, Stream), cpal::Error>,
) -> Result<(T, Stream)> {
    let config = |buffer_size| StreamConfig {
        channels,
        sample_rate: SAMPLE_RATE,
        buffer_size,
    };
    let (samples, stream) = build(config(BufferSize::Fixed(DEVICE_BUFFER)))
        .or_else(|_| build(config(BufferSize::Default)))?;
    stream.play()?;
    Ok((samples, stream))
}

/// Plays one stereo sample on a device with any number of channels.
fn play_frame(samples: &mut Consumer<f32>, frame: &mut [f32]) {
    let left = samples.pop().unwrap_or(0.0);
    let right = samples.pop().unwrap_or(0.0);
    match frame {
        [mono] => *mono = (left + right) / 2.0,
        [first, second, rest @ ..] => {
            (*first, *second) = (left, right);
            rest.fill(0.0);
        }
        [] => {}
    }
}

/// Set once a stream has died.
#[derive(Clone, Default)]
struct Failure(Arc<Mutex<Option<String>>>);

impl Failure {
    fn handler(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let failure = self.clone();
        move |err| match err.kind() {
            // The stream survives these.
            ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {}
            _ => *failure.0.lock().unwrap() = Some(err.to_string()),
        }
    }

    fn check(&self) -> Result<()> {
        match &*self.0.lock().unwrap() {
            Some(error) => bail!("{error}"),
            None => Ok(()),
        }
    }
}

struct SystemMicrophone {
    samples: Consumer<f32>,
    failure: Failure,
    _stream: Stream,
}

impl Microphone for SystemMicrophone {
    fn read(&mut self) -> Result<Option<MonoFrame>> {
        self.failure.check()?;
        while self.samples.slots() > RECORDED_BACKLOG {
            self.samples.read_chunk(FRAME_SAMPLES)?.commit_all();
        }
        let Ok(recorded) = self.samples.read_chunk(FRAME_SAMPLES) else {
            return Ok(None);
        };
        let mut frame = [0.0; FRAME_SAMPLES];
        for (sample, recorded) in frame.iter_mut().zip(recorded) {
            *sample = recorded.clamp(-1.0, 1.0);
        }
        Ok(Some(frame))
    }
}

struct SystemSpeaker {
    samples: Producer<f32>,
    failure: Failure,
    _stream: Stream,
}

impl Speaker for SystemSpeaker {
    fn wants_frame(&mut self) -> Result<bool> {
        self.failure.check()?;
        Ok(PLAYBACK_CAPACITY - self.samples.slots() < PLAYBACK_RESERVE)
    }

    fn play(&mut self, frame: &StereoFrame) {
        for &sample in frame {
            // There is room: frames are only played when wanted.
            let _ = self.samples.push(sample);
        }
    }
}
