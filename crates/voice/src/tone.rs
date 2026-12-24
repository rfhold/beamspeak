//! Tones for exercising the voice path, and measurements to recognize them.

use std::f64::consts::TAU;

use crate::{FRAME_SAMPLES, MonoFrame, SAMPLE_RATE};

/// Frame number `index` of a continuous sine wave.
pub fn frame(index: usize, hz: f64, amplitude: f32) -> MonoFrame {
    std::array::from_fn(|i| {
        let seconds = (index * FRAME_SAMPLES + i) as f64 / f64::from(SAMPLE_RATE);
        amplitude * (TAU * hz * seconds).sin() as f32
    })
}

/// Frequency of a clean tone, from its rising zero crossings.
pub fn frequency(pcm: &[f32]) -> f64 {
    let rising: Vec<usize> = (1..pcm.len())
        .filter(|&i| pcm[i - 1] < 0.0 && pcm[i] >= 0.0)
        .collect();
    match rising[..] {
        [first, .., last] => {
            (rising.len() - 1) as f64 * f64::from(SAMPLE_RATE) / (last - first) as f64
        }
        _ => 0.0,
    }
}

pub fn rms(pcm: &[f32]) -> f32 {
    (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len().max(1) as f32).sqrt()
}
