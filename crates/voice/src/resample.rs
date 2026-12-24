//! From the rate of voice to that of speech recognition.

use std::f32::consts::PI;

/// 48 kHz in, 16 kHz out.
const FACTOR: usize = 3;
const TAPS: usize = 48;
/// Relative to the input rate: 7.2 kHz, a little below what 16 kHz can carry.
const CUTOFF: f32 = 0.15;

pub struct Downsampler {
    filter: [f32; TAPS],
    /// The end of the input so far, which the next output also depends on.
    recent: Vec<f32>,
}

impl Default for Downsampler {
    fn default() -> Self {
        let mut filter = std::array::from_fn(|i| {
            let x = i as f32 - (TAPS - 1) as f32 / 2.0;
            let window = 0.5 - 0.5 * (2.0 * PI * (i as f32 + 0.5) / TAPS as f32).cos();
            (2.0 * PI * CUTOFF * x).sin() / x * window
        });
        let sum: f32 = filter.iter().sum();
        filter.iter_mut().for_each(|tap| *tap /= sum);
        Self {
            filter,
            recent: vec![0.0; TAPS - FACTOR],
        }
    }
}

impl Downsampler {
    /// Appends the result to `out`.
    pub fn push(&mut self, pcm: &[f32], out: &mut Vec<f32>) {
        self.recent.extend_from_slice(pcm);
        let windows = self.recent.windows(TAPS).step_by(FACTOR);
        let before = out.len();
        out.extend(windows.map(|window| {
            let products = window.iter().zip(&self.filter).map(|(a, b)| a * b);
            products.sum::<f32>()
        }));
        self.recent.drain(..(out.len() - before) * FACTOR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tone;

    /// The level of a tone afterwards, relative to before.
    fn kept(hz: f64) -> f32 {
        let (mut downsampler, mut out) = (Downsampler::default(), Vec::new());
        for index in 0..50 {
            downsampler.push(&tone::frame(index, hz, 0.5), &mut out);
        }
        assert_eq!(out.len(), 16_000);
        tone::rms(&out[100..]) / tone::rms(&tone::frame(0, 1000.0, 0.5))
    }

    #[test]
    fn keeps_speech_and_drops_what_would_alias() {
        assert!((kept(300.0) - 1.0).abs() < 0.02);
        assert!((kept(4000.0) - 1.0).abs() < 0.05);
        assert!(kept(10_000.0) < 0.02);
        assert!(kept(15_000.0) < 0.01);
    }

    #[test]
    fn pieces_give_the_same_as_the_whole() {
        let input = tone::frame(0, 700.0, 0.5);
        let (mut whole, mut pieces) = (Vec::new(), Vec::new());
        Downsampler::default().push(&input, &mut whole);
        let mut downsampler = Downsampler::default();
        for piece in input.chunks(100) {
            downsampler.push(piece, &mut pieces);
        }
        assert_eq!(whole, pieces);
    }
}
