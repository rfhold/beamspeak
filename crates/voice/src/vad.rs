//! Voice detection by loudness. It cannot tell speech from other sounds.

use crate::tone::rms;

/// Others who are louder than this count as speaking.
pub const SPEAKING_DB: f32 = -40.0;

/// Loudness relative to full scale. Silence is negative infinity.
pub fn level_db(pcm: &[f32]) -> f32 {
    20.0 * rms(pcm).log10()
}

/// Opens above a level and stays open briefly, so pauses between syllables
/// are not cut out.
#[derive(Debug, Clone)]
pub struct VoiceGate {
    threshold_db: f32,
    hold: u32,
    remaining: u32,
}

impl VoiceGate {
    pub const DEFAULT_DB: f32 = -36.0;

    /// `hold` is how many quiet blocks pass before the gate closes.
    pub fn new(threshold_db: f32, hold: u32) -> Self {
        Self {
            threshold_db,
            hold,
            remaining: 0,
        }
    }

    /// Feeds the next block of audio; returns whether the gate is open.
    pub fn open(&mut self, pcm: &[f32]) -> bool {
        if level_db(pcm) >= self.threshold_db {
            self.remaining = self.hold;
            return true;
        }
        let open = self.remaining > 0;
        self.remaining = self.remaining.saturating_sub(1);
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tone;

    #[test]
    fn full_scale_sine_is_minus_three_db() {
        assert!((level_db(&tone::frame(0, 1000.0, 1.0)) + 3.01).abs() < 0.05);
        assert_eq!(level_db(&[0.0; 10]), f32::NEG_INFINITY);
    }

    #[test]
    fn opens_for_loud_audio_and_holds_through_pauses() {
        let (loud, quiet) = (tone::frame(0, 440.0, 0.3), tone::frame(0, 440.0, 0.003));
        let mut gate = VoiceGate::new(VoiceGate::DEFAULT_DB, 2);
        let heard = [&quiet, &loud, &quiet, &quiet, &quiet].map(|pcm| gate.open(pcm));
        assert_eq!(heard, [false, true, true, true, false]);
    }
}
