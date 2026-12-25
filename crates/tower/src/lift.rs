use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::layout::Layout;
use crate::plan::{FLOOR_HEIGHT, floor_height};

/// In meters per second.
const SPEED: f32 = 3.0;
/// For setting off and arriving gently.
const EASING: f32 = 0.6;

/// One ride. Since everyone knows how long ago it began, everyone sees the
/// lift at the same height.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Lift {
    /// The height it left from.
    from: f32,
    /// The floor it goes to.
    pub to: usize,
}

impl Lift {
    pub fn parse(json: &[u8]) -> Option<Self> {
        serde_json::from_slice(json).ok()
    }

    pub fn to_json(self) -> Vec<u8> {
        serde_json::to_vec(&self).unwrap_or_default()
    }

    /// The ride that begins if someone sends it to a floor now.
    pub fn sent(self, layout: &Layout, age: Duration, to: usize) -> Self {
        let from = self.height(layout, age);
        Self { from, to }
    }

    /// `age` is how long ago the ride began.
    pub fn height(self, layout: &Layout, age: Duration) -> f32 {
        // Anyone may send anything.
        let top = layout.floors.len().saturating_sub(1);
        let from = self.from.clamp(0.0, floor_height(top));
        let distance = floor_height(self.to.min(top)) - from;
        let duration = distance.abs() / SPEED + EASING;
        let progress = (age.as_secs_f32() / duration).min(1.0);
        from + distance * progress * progress * (3.0 - 2.0 * progress)
    }

    /// Whether it has arrived.
    pub fn rests(self, layout: &Layout, age: Duration) -> bool {
        let top = layout.floors.len().saturating_sub(1);
        self.height(layout, age) == floor_height(self.to.min(top))
    }

    /// The floor that the lift is level with, if any.
    pub fn floor_at(height: f32) -> Option<usize> {
        let floor = (height / FLOOR_HEIGHT).round();
        let level = (height - floor * FLOOR_HEIGHT).abs() < 0.15;
        level.then_some(floor as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::tower;

    #[test]
    fn rides_can_be_redirected_without_a_jump() {
        let layout = tower(4, 0);
        let after = Duration::from_secs_f32;
        let up = Lift::default().sent(&layout, after(9.0), 3);
        assert_eq!(up.height(&layout, after(0.0)), 0.0);
        assert_eq!(up.height(&layout, after(60.0)), floor_height(3));

        let halfway = up.height(&layout, after(2.0));
        assert!((1.0..floor_height(3) - 1.0).contains(&halfway));
        let down = up.sent(&layout, after(2.0), 0);
        assert_eq!(down.height(&layout, after(0.0)), halfway);
        assert_eq!(Lift::floor_at(down.height(&layout, after(60.0))), Some(0));
        assert_eq!(Lift::floor_at(halfway), None);
    }

    #[test]
    fn nonsense_keeps_the_lift_inside() {
        let layout = tower(2, 0);
        assert_eq!(Lift::parse(b"up"), None);
        let wild = Lift::parse(br#"{"from": 1e30, "to": 99}"#).unwrap();
        for seconds in [0, 1, 99] {
            let height = wild.height(&layout, Duration::from_secs(seconds));
            assert!((0.0..=floor_height(1)).contains(&height));
        }
    }
}
