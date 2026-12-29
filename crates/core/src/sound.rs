//! What calls sound like, the same in every client.

use std::f32::consts::TAU;

use crate::state::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// Someone calls the user.
    Ring,
    /// Someone calls while the user talks elsewhere.
    Waiting,
    /// The user calls someone.
    Calling,
}

impl Sound {
    /// What to play now, if anything. `voice` is [`crate::Client::voice`].
    pub fn of(voice: &State) -> Option<Self> {
        let rings = voice.ringing.iter().any(|it| !it.quiet);
        match (rings, voice.in_voice) {
            (true, true) => Some(Self::Waiting),
            (true, false) => Some(Self::Ring),
            _ => (!voice.calling.is_empty()).then_some(Self::Calling),
        }
    }

    /// After how many seconds it begins again.
    pub fn period(self) -> f32 {
        match self {
            Self::Ring => 3.,
            Self::Waiting => 8.,
            Self::Calling => 4.,
        }
    }

    /// Start and length in seconds, and pitch in Hz.
    fn notes(self) -> &'static [(f32, f32, f32)] {
        match self {
            Self::Ring => &[(0., 0.5, 659.3), (0.18, 0.5, 784.), (0.36, 1.1, 987.8)],
            Self::Waiting => &[(0., 0.25, 784.), (0.3, 0.25, 784.)],
            Self::Calling => &[(0., 1.2, 392.), (0., 1.2, 493.9)],
        }
    }

    fn volume(self) -> f32 {
        match self {
            Self::Ring => 0.2,
            Self::Waiting | Self::Calling => 0.07,
        }
    }

    /// The sample at this many seconds from the beginning.
    pub fn sample(self, seconds: f32) -> f32 {
        let now = seconds % self.period();
        let notes = self.notes().iter().map(|&(start, length, hz)| {
            let at = now - start;
            if !(0. ..length).contains(&at) {
                return 0.;
            }
            // Clicks unless it begins and ends softly.
            let loudness = (at / 0.01).min(1.) * (1. - at / length);
            let angle = TAU * hz * at;
            loudness * (angle.sin() + 0.25 * (2. * angle).sin())
        });
        self.volume() * notes.sum::<f32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_loud_enough_do_not_clip_and_pause() {
        for sound in [Sound::Ring, Sound::Waiting, Sound::Calling] {
            let count = (sound.period() * 48000.) as usize;
            let samples = (0..count).map(|i| sound.sample(i as f32 / 48000.));
            let samples: Vec<_> = samples.collect();
            let peak = samples.iter().fold(0f32, |peak, it| peak.max(it.abs()));
            assert!((0.05..0.8).contains(&peak), "{sound:?}: {peak}");
            assert!(samples[count / 2 + 1..].iter().all(|it| *it == 0.));
            let steps = samples.windows(2).map(|it| (it[1] - it[0]).abs());
            assert!(steps.fold(0., f32::max) < 0.1, "{sound:?} clicks");
        }
    }
}
