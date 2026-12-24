//! Mixes everyone's packets into one stereo stream.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use crate::codec::Decoder;
use crate::jitter::{JitterBuffer, Playout};
use crate::proximity::Gains;
use crate::vad::{SPEAKING_DB, VoiceGate};
use crate::{FRAME_SAMPLES, MonoFrame, StereoFrame};

const SPEAKING_HOLD: u32 = 15;

#[derive(Default)]
pub struct Mixer {
    sources: BTreeMap<u64, Source>,
    last_stream: u64,
}

/// Tells streams apart in one incoming track, which the relay gives to
/// different people over time.
#[derive(Default)]
pub struct Slot {
    /// The source, stream and number of the newest packet.
    newest: Option<(u64, u64, u16)>,
}

impl Slot {
    /// The stream that a packet is part of, or `None` if it comes too late.
    pub fn stream(&mut self, source: u64, sequence: u16, mixer: &mut Mixer) -> Option<u64> {
        let late = |newest: u16| sequence.wrapping_sub(newest) >= 1 << 15;
        let stream = match self.newest {
            Some((speaker, stream, newest)) if late(newest) => {
                return (speaker == source).then_some(stream);
            }
            // Unless they were in another slot in the meantime.
            Some((speaker, stream, _)) if speaker == source && mixer.plays(source, stream) => {
                stream
            }
            _ => {
                mixer.last_stream += 1;
                mixer.last_stream
            }
        };
        self.newest = Some((source, stream, sequence));
        Some(stream)
    }
}

/// Someone who may be heard.
struct Source {
    gains: Gains,
    /// Gains the last frame ended on. Moving gradually avoids clicks.
    applied: Gains,
    gate: VoiceGate,
    speaking: bool,
    /// Present once they have been heard.
    stream: Option<Stream>,
}

/// Packets that are numbered in one sequence.
struct Stream {
    number: u64,
    jitter: JitterBuffer,
    decoder: Decoder,
    /// Decoded audio not yet played.
    pcm: VecDeque<f32>,
    packet_samples: usize,
}

pub struct Packet {
    /// Whose voice it is.
    pub source: u64,
    /// Which sequence it is numbered in, from [`Slot::stream`].
    pub stream: u64,
    pub sequence: u16,
    pub timestamp: u32,
    pub arrival: Duration,
    pub payload: Vec<u8>,
}

impl Mixer {
    /// Sets who may be heard, and how loud. Forgets everyone else.
    pub fn set_gains(&mut self, gains: impl IntoIterator<Item = (u64, Gains)>) {
        let mut before = std::mem::take(&mut self.sources);
        for (id, gains) in gains {
            let mut source = before.remove(&id).unwrap_or_else(Source::new);
            source.gains = gains;
            self.sources.insert(id, source);
        }
    }

    fn plays(&self, source: u64, stream: u64) -> bool {
        let source = self.sources.get(&source);
        let playing = source.and_then(|source| source.stream.as_ref());
        playing.is_some_and(|playing| playing.number == stream)
    }

    /// Accepts one RTP packet. Those from unknown sources and from earlier
    /// streams are dropped.
    pub fn push(&mut self, packet: Packet) {
        let Some(source) = self.sources.get_mut(&packet.source) else {
            return;
        };
        if source
            .stream
            .as_ref()
            .is_none_or(|stream| stream.number < packet.stream)
        {
            source.stream = Stream::new(packet.stream).ok();
        }
        if let Some(stream) = &mut source.stream
            && stream.number == packet.stream
        {
            let Packet {
                sequence,
                timestamp,
                arrival,
                payload,
                ..
            } = packet;
            stream.jitter.push(sequence, timestamp, arrival, payload);
        }
    }

    pub fn mix(&mut self) -> StereoFrame {
        let mut out = [0.0; FRAME_SAMPLES * 2];
        for source in self.sources.values_mut() {
            source.mix_into(&mut out);
        }
        out.map(soft_clip)
    }

    /// Sources heard talking in the last mixed frame.
    pub fn speaking(&self) -> BTreeSet<u64> {
        let speaking = self.sources.iter().filter(|(_, source)| source.speaking);
        speaking.map(|(&id, _)| id).collect()
    }
}

impl Source {
    fn new() -> Self {
        Self {
            gains: Gains::SILENT,
            applied: Gains::SILENT,
            gate: VoiceGate::new(SPEAKING_DB, SPEAKING_HOLD),
            speaking: false,
            stream: None,
        }
    }

    fn mix_into(&mut self, out: &mut StereoFrame) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        let frame = stream.next_frame();
        self.speaking = self.gate.open(&frame);
        let from = std::mem::replace(&mut self.applied, self.gains);
        for (i, (sample, pair)) in frame.iter().zip(out.as_chunks_mut::<2>().0).enumerate() {
            let progress = (i + 1) as f32 / FRAME_SAMPLES as f32;
            pair[0] += sample * lerp(from.left, self.gains.left, progress);
            pair[1] += sample * lerp(from.right, self.gains.right, progress);
        }
    }
}

impl Stream {
    fn new(number: u64) -> opus::Result<Self> {
        Ok(Self {
            number,
            jitter: JitterBuffer::default(),
            decoder: Decoder::new()?,
            pcm: VecDeque::new(),
            packet_samples: FRAME_SAMPLES,
        })
    }

    /// The next frame, padded with silence when there is nothing to play.
    fn next_frame(&mut self) -> MonoFrame {
        while self.pcm.len() < FRAME_SAMPLES {
            let decoded = match self.jitter.pull() {
                Playout::Packet(packet) => self.decoder.decode(&packet),
                Playout::Lost { next } => {
                    self.decoder.conceal(next.as_deref(), self.packet_samples)
                }
                Playout::Idle => break,
            };
            // A corrupt packet costs a moment of silence.
            let pcm = decoded.unwrap_or_else(|_| vec![0.0; self.packet_samples]);
            self.packet_samples = pcm.len().max(1);
            self.pcm.extend(pcm);
        }
        std::array::from_fn(|_| self.pcm.pop_front().unwrap_or(0.0))
    }
}

fn lerp(from: f32, to: f32, progress: f32) -> f32 {
    from + (to - from) * progress
}

/// Leaves normal levels alone and squeezes louder ones below full scale.
fn soft_clip(sample: f32) -> f32 {
    const KNEE: f32 = 0.8;
    const ROOM: f32 = 1.0 - KNEE;
    let over = (sample.abs() - KNEE) / ROOM;
    if over <= 0.0 {
        sample
    } else {
        (KNEE + ROOM * over / (1.0 + over)).copysign(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME;
    use crate::codec::Encoder;
    use crate::tone::{self, frequency, rms};

    const LEFT: Gains = Gains {
        left: 1.0,
        right: 0.0,
    };
    const RIGHT: Gains = Gains {
        left: 0.0,
        right: 0.5,
    };

    fn numbered(source: u64, stream: u64, sequence: u16, payload: Vec<u8>) -> Packet {
        Packet {
            source,
            stream,
            sequence,
            timestamp: u32::from(sequence) * 960,
            arrival: FRAME * sequence.into(),
            payload,
        }
    }

    /// Plays one tone per source through real packets, dropping those `lost`
    /// picks. Returns the left and right channels once settled.
    fn play(sources: &[(f64, Gains)], lost: impl Fn(usize) -> bool) -> [Vec<f32>; 2] {
        let mut mixer = Mixer::default();
        let mut encoders = Vec::new();
        let gains = sources.iter().map(|(_, gains)| *gains);
        mixer.set_gains((0..).zip(gains));
        encoders.resize_with(sources.len(), || Encoder::new().unwrap());
        let mut channels = [vec![], vec![]];
        for i in 0..60 {
            for (id, encoder) in encoders.iter_mut().enumerate() {
                let packet = encoder.encode(&tone::frame(i, sources[id].0, 0.4)).unwrap();
                if !lost(i) {
                    mixer.push(numbered(id as u64, 0, i as u16, packet));
                }
            }
            for pair in mixer.mix().as_chunks::<2>().0 {
                channels[0].push(pair[0]);
                channels[1].push(pair[1]);
            }
        }
        assert_eq!(mixer.speaking().len(), sources.len());
        channels.map(|mut pcm| pcm.split_off(FRAME_SAMPLES * 10))
    }

    #[test]
    fn sources_keep_their_own_gains() {
        let [left, right] = play(&[(440.0, LEFT), (1000.0, RIGHT)], |_| false);
        assert!((frequency(&left) - 440.0).abs() < 5.0);
        assert!((frequency(&right) - 1000.0).abs() < 5.0);
        assert!((rms(&left) / rms(&right) - 2.0).abs() < 0.2);
    }

    #[test]
    fn lost_packets_leave_no_holes() {
        let [left, _] = play(&[(440.0, Gains::FULL)], |i| i % 10 == 5);
        assert!((frequency(&left) - 440.0).abs() < 15.0);
        assert!(left.chunks(FRAME_SAMPLES).all(|frame| rms(frame) > 0.05));
    }

    /// The relay may carry a voice in another slot, where numbers are lower.
    #[test]
    fn a_voice_goes_on_in_a_later_stream() {
        let mut mixer = Mixer::default();
        let mut encoder = Encoder::new().unwrap();
        let mut level = |stream, first: u16| {
            mixer.set_gains([(1, Gains::FULL)]);
            let mut last = 0.0;
            for i in 0..10 {
                let frame = tone::frame(i, 440.0, 0.4);
                let packet = encoder.encode(&frame).unwrap();
                mixer.push(numbered(1, stream, first + i as u16, packet));
                last = rms(&mixer.mix());
            }
            last
        };
        assert!(level(1, 5000) > 0.05);
        assert!(level(2, 10) > 0.05);
        // What is left of an earlier stream does not interrupt.
        mixer.push(numbered(1, 1, 5010, vec![]));
        assert_eq!(mixer.sources[&1].stream.as_ref().unwrap().number, 2);
        mixer.set_gains([]);
        assert_eq!(mixer.mix(), [0.0; FRAME_SAMPLES * 2]);
    }

    #[test]
    fn slots_tell_streams_apart() {
        let mut mixer = Mixer::default();
        mixer.set_gains([(1, Gains::FULL), (2, Gains::FULL)]);
        let mut slots = [Slot::default(), Slot::default()];
        let mut hear = |slot: usize, source, sequence| {
            let stream = slots[slot].stream(source, sequence, &mut mixer)?;
            mixer.push(numbered(source, stream, sequence, vec![]));
            assert!(mixer.plays(source, stream) || sequence == 9);
            Some(stream)
        };
        let first = hear(1, 1, 10);
        assert_eq!(hear(1, 1, 12), first);
        assert_eq!(hear(1, 1, 11), first);
        // To another slot and back.
        assert_ne!(hear(0, 1, 500), first);
        assert_eq!(hear(1, 1, 9), first);
        let third = hear(1, 1, 13);
        assert_ne!(third, first);
        // Someone else takes over.
        assert_ne!(hear(1, 2, 14), third);
        assert_eq!(hear(1, 1, 13), None);
    }

    #[test]
    fn garbage_packets_are_harmless() {
        let mut mixer = Mixer::default();
        mixer.set_gains([(1, Gains::FULL)]);
        for i in 0..10 {
            mixer.push(numbered(1, 0, i, vec![0xff; 7]));
            assert!(mixer.mix().iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn loud_mixes_stay_below_full_scale() {
        for sample in [0.5, 0.9, 1.5, 10.0] {
            assert!(soft_clip(sample) < 1.0);
            assert_eq!(soft_clip(-sample), -soft_clip(sample));
        }
    }
}
