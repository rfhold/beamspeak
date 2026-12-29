//! Opus tuned for speech: mono, 20 ms frames, redundancy against loss.

use opus::{Application, Bitrate, Channels, Result};

use crate::{MonoFrame, SAMPLE_RATE};

/// The longest packet Opus allows is 120 ms.
const MAX_SAMPLES: usize = 5760;
/// Fits one network packet.
const MAX_BYTES: usize = 1000;
const BITS_PER_SECOND: i32 = 32_000;
const MUSIC_BITS_PER_SECOND: i32 = 64_000;
const EXPECTED_LOSS_PERCENT: i32 = 5;

pub struct Encoder(opus::Encoder);

impl Encoder {
    pub fn new() -> Result<Self> {
        let mut encoder = opus::Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)?;
        encoder.set_bitrate(Bitrate::Bits(BITS_PER_SECOND))?;
        encoder.set_inband_fec(true)?;
        encoder.set_packet_loss_perc(EXPECTED_LOSS_PERCENT)?;
        Ok(Self(encoder))
    }

    /// For whatever a shared window plays.
    pub fn for_music() -> Result<Self> {
        let mut encoder = opus::Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Audio)?;
        encoder.set_bitrate(Bitrate::Bits(MUSIC_BITS_PER_SECOND))?;
        Ok(Self(encoder))
    }

    pub fn encode(&mut self, frame: &MonoFrame) -> Result<Vec<u8>> {
        self.0.encode_vec_float(frame, MAX_BYTES)
    }
}

pub struct Decoder(opus::Decoder);

impl Decoder {
    pub fn new() -> Result<Self> {
        opus::Decoder::new(SAMPLE_RATE, Channels::Mono).map(Self)
    }

    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<f32>> {
        self.run(packet, MAX_SAMPLES, false)
    }

    /// Fills in for a lost packet of `samples`, using the redundancy in the
    /// packet after it if there is one.
    pub fn conceal(&mut self, next: Option<&[u8]>, samples: usize) -> Result<Vec<f32>> {
        self.run(next.unwrap_or_default(), samples, next.is_some())
    }

    fn run(&mut self, packet: &[u8], samples: usize, recover: bool) -> Result<Vec<f32>> {
        let mut pcm = vec![0.0; samples];
        let decoded = self.0.decode_float(packet, &mut pcm, recover)?;
        pcm.truncate(decoded);
        Ok(pcm)
    }
}
