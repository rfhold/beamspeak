//! Distance attenuation and stereo panning.
//!
//! Conveys distance and left/right, but not height or front/back.
//! Coordinates are right-handed with +Y up and -Z forward, as in Bevy.

use std::f32::consts::FRAC_PI_4;
use std::ops::Mul;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub position: [f32; 3],
    /// Unit quaternion, `[x, y, z, w]`.
    pub orientation: [f32; 4],
}

impl Pose {
    pub fn at(position: [f32; 3]) -> Self {
        Self {
            position,
            orientation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// This pose's +X axis in world space.
    fn right(&self) -> [f32; 3] {
        let [x, y, z, w] = self.orientation;
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + w * z),
            2.0 * (x * z - w * y),
        ]
    }
}

/// Volume per output channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gains {
    pub left: f32,
    pub right: f32,
}

impl Mul<f32> for Gains {
    type Output = Self;

    fn mul(self, volume: f32) -> Self {
        Self {
            left: self.left * volume,
            right: self.right * volume,
        }
    }
}

impl Gains {
    pub const SILENT: Self = Self {
        left: 0.0,
        right: 0.0,
    };
    pub const FULL: Self = Self {
        left: 1.0,
        right: 1.0,
    };
}

/// How voices reach a listener.
#[derive(Debug, Clone, Copy)]
pub struct Hearing {
    pub falloff: Falloff,
    /// How much of a voice walls let through between two places, from 0 to 1.
    pub walls: fn([f32; 3], [f32; 3]) -> f32,
}

impl From<Falloff> for Hearing {
    /// Without any walls.
    fn from(falloff: Falloff) -> Self {
        Self {
            falloff,
            walls: |_, _| 1.0,
        }
    }
}

impl Hearing {
    /// What `listener` hears of someone at `source`.
    pub fn gains(&self, listener: &Pose, source: [f32; 3]) -> Gains {
        self.falloff.gains(listener, source) * (self.walls)(listener.position, source)
    }
}

/// How voices fade with distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Falloff {
    /// Full volume up to here.
    pub near: f32,
    /// Silent from here on.
    pub far: f32,
}

impl Falloff {
    /// What `listener` hears of someone at `source`.
    pub fn gains(&self, listener: &Pose, source: [f32; 3]) -> Gains {
        let offset: [f32; 3] = std::array::from_fn(|i| source[i] - listener.position[i]);
        let distance = dot(offset, offset).sqrt();
        let volume = self.volume(distance);
        if volume == 0.0 {
            return Gains::SILENT;
        }
        // Someone standing inside the listener has no direction.
        let pan = if distance > 0.1 {
            (dot(offset, listener.right()) / distance).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let angle = (pan + 1.0) * FRAC_PI_4;
        Gains {
            left: volume * angle.cos(),
            right: volume * angle.sin(),
        }
    }

    pub fn volume(&self, distance: f32) -> f32 {
        if distance <= self.near {
            1.0
        } else if distance < self.far {
            let fade = (self.far - distance) / (self.far - self.near);
            self.near / distance * fade
        } else {
            0.0
        }
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FALLOFF: Falloff = Falloff {
        near: 2.0,
        far: 20.0,
    };

    #[test]
    fn volume_falls_steadily_to_silence() {
        let volumes: Vec<f32> = (0..25).map(|d| FALLOFF.volume(d as f32)).collect();
        assert!(volumes.is_sorted_by(|a, b| a >= b));
        assert_eq!(volumes[2], 1.0);
        assert!(volumes[19] > 0.0);
        assert_eq!(volumes[20], 0.0);
        assert_eq!(FALLOFF.volume(f32::NAN), 0.0);
    }

    #[test]
    fn panning_follows_the_listeners_heading() {
        let source = [5.0, 0.0, 0.0];
        let facing = |degrees: f32| {
            let half = degrees.to_radians() / 2.0;
            let listener = Pose {
                position: [0.0; 3],
                orientation: [0.0, half.sin(), 0.0, half.cos()],
            };
            FALLOFF.gains(&listener, source)
        };
        let (ahead, behind, toward) = (facing(0.0), facing(180.0), facing(-90.0));
        assert!(ahead.right > 10.0 * ahead.left);
        assert!(behind.left > 10.0 * behind.right);
        assert!((toward.left - toward.right).abs() < 1e-5);
    }
}
