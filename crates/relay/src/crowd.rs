//! Decides who hears whom.

use std::collections::{HashMap, HashSet};

/// The game's own number for a player. Clients see it on every voice.
pub type PlayerId = u32;

/// People being heard count as closer by this share of the range, so that a
/// milling crowd does not keep taking each other's slots.
const STICKINESS: f32 = 0.2;

#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// How far voices carry.
    pub range: f32,
    /// How many people one player hears at once.
    pub slots: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Voices never cross rooms. Use one per instance, floor or private call.
    pub room: u32,
    pub position: [f32; 3],
}

/// Where everyone is and whom they may hear.
#[derive(Debug)]
pub struct Crowd {
    rules: Rules,
    players: HashMap<PlayerId, Player>,
    /// Counts decisions.
    turn: u64,
}

/// Someone being heard, from the moment they got a slot until they lose it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Turn {
    pub speaker: PlayerId,
    /// Later turns have larger numbers.
    pub since: u64,
}

#[derive(Debug)]
struct Player {
    place: Place,
    muted: bool,
    blocked: HashSet<PlayerId>,
    hears: Vec<Option<Turn>>,
}

/// Part of a room as wide as voices carry, so that whoever can be heard is in
/// the same or a neighboring cell.
type Cell = (u32, i32, i32);

impl Crowd {
    pub(crate) fn new(rules: Rules) -> Self {
        Self {
            rules,
            players: HashMap::new(),
            turn: 0,
        }
    }

    /// Moves a player, or adds them.
    pub fn place(&mut self, id: PlayerId, place: Place) {
        let slots = self.rules.slots;
        let player = self.players.entry(id).or_insert_with(|| Player {
            place,
            muted: false,
            blocked: HashSet::new(),
            hears: vec![None; slots],
        });
        player.place = place;
    }

    pub fn remove(&mut self, id: PlayerId) {
        self.players.remove(&id);
    }

    /// Keeps everyone from hearing `id`. Does nothing before they are placed.
    pub fn set_muted(&mut self, id: PlayerId, muted: bool) {
        if let Some(player) = self.players.get_mut(&id) {
            player.muted = muted;
        }
    }

    /// Keeps two players from hearing each other, if `id` has been placed.
    pub fn set_blocked(&mut self, id: PlayerId, other: PlayerId, blocked: bool) {
        if let Some(player) = self.players.get_mut(&id) {
            if blocked {
                player.blocked.insert(other);
            } else {
                player.blocked.remove(&other);
            }
        }
    }

    /// Whom each player hears now, by slot. People keep their slot for as
    /// long as they are heard.
    pub(crate) fn assign(
        &mut self,
        talks: impl Fn(PlayerId) -> bool,
    ) -> impl Iterator<Item = (PlayerId, &[Option<Turn>])> {
        self.turn += 1;
        let mut talkers: HashMap<Cell, Vec<(PlayerId, &Player)>> = HashMap::new();
        for (&id, player) in &self.players {
            if !player.muted && talks(id) {
                let cell = self.rules.cell(&player.place, 0, 0);
                talkers.entry(cell).or_default().push((id, player));
            }
        }

        let mut changes = Vec::new();
        for (&id, player) in &self.players {
            let mut near = Vec::new();
            for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                let cell = self.rules.cell(&player.place, dx, dz);
                for &(other, talker) in talkers.get(&cell).into_iter().flatten() {
                    let mut distance = distance(player.place.position, talker.place.position);
                    // Not the other way around, so that NaN is out of range.
                    let audible = distance <= self.rules.range;
                    if other == id || !audible || blocked(id, player, other, talker) {
                        continue;
                    }
                    if player
                        .hears
                        .iter()
                        .flatten()
                        .any(|turn| turn.speaker == other)
                    {
                        distance -= STICKINESS * self.rules.range;
                    }
                    near.push((distance, other));
                }
            }
            if near.len() > self.rules.slots {
                near.select_nth_unstable_by(self.rules.slots, |a, b| a.0.total_cmp(&b.0));
                near.truncate(self.rules.slots);
            }
            let hears = arrange(
                &player.hears,
                near.into_iter().map(|(_, other)| other),
                self.turn,
            );
            if hears != player.hears {
                changes.push((id, hears));
            }
        }
        for (id, hears) in changes {
            if let Some(player) = self.players.get_mut(&id) {
                player.hears = hears;
            }
        }
        self.players
            .iter()
            .map(|(&id, player)| (id, player.hears.as_slice()))
    }
}

fn blocked(a: PlayerId, player: &Player, b: PlayerId, other: &Player) -> bool {
    player.blocked.contains(&b) || other.blocked.contains(&a)
}

impl Rules {
    fn cell(&self, place: &Place, dx: i32, dz: i32) -> Cell {
        let along = |axis: usize| (place.position[axis] / self.range).floor() as i32;
        let (x, z) = (along(0).saturating_add(dx), along(2).saturating_add(dz));
        (place.room, x, z)
    }
}

/// Fills the slots with `chosen`, leaving whoever has one already in place.
fn arrange(
    slots: &[Option<Turn>],
    chosen: impl Iterator<Item = PlayerId>,
    since: u64,
) -> Vec<Option<Turn>> {
    let has_slot = |id: &PlayerId| slots.iter().flatten().any(|turn| turn.speaker == *id);
    let (kept, new): (Vec<_>, Vec<_>) = chosen.partition(has_slot);
    let mut new = new.into_iter().map(|speaker| Turn { speaker, since });
    slots
        .iter()
        .map(|slot| {
            slot.filter(|turn| kept.contains(&turn.speaker))
                .or_else(|| new.next())
        })
        .collect()
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let squares = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b));
    squares.sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules {
        range: 10.0,
        slots: 2,
    };

    fn at(x: f32) -> Place {
        Place {
            room: 0,
            position: [x, 0.0, 0.0],
        }
    }

    /// Player 0 at the origin, and the others where told.
    fn crowd(others: &[(PlayerId, f32)]) -> Crowd {
        let mut crowd = Crowd::new(RULES);
        crowd.place(0, at(0.0));
        for &(id, x) in others {
            crowd.place(id, at(x));
        }
        crowd
    }

    fn heard_by(crowd: &mut Crowd, id: PlayerId) -> Vec<Option<PlayerId>> {
        let mut all = crowd.assign(|_| true);
        let heard = all.find(|(player, _)| *player == id).unwrap().1;
        speakers(heard)
    }

    fn speakers(slots: &[Option<Turn>]) -> Vec<Option<PlayerId>> {
        slots
            .iter()
            .map(|slot| Some(slot.as_ref()?.speaker))
            .collect()
    }

    fn sorted(crowd: &mut Crowd) -> Vec<PlayerId> {
        let mut heard: Vec<_> = heard_by(crowd, 0).into_iter().flatten().collect();
        heard.sort_unstable();
        heard
    }

    #[test]
    fn the_nearest_talkers_are_heard() {
        let mut crowd = crowd(&[(1, 9.0), (2, -3.0), (3, 1.0), (4, 10.5)]);
        assert_eq!(sorted(&mut crowd), [2, 3]);
        let quiet = |id| id != 3;
        let heard = speakers(crowd.assign(quiet).find(|(id, _)| *id == 0).unwrap().1);
        assert!(heard.contains(&Some(1)) && heard.contains(&Some(2)));
    }

    #[test]
    fn those_still_heard_keep_their_slot() {
        let mut crowd = crowd(&[(1, 2.0), (2, 3.0)]);
        let before = heard_by(&mut crowd, 0);
        let slot = before.iter().position(|id| *id == Some(2)).unwrap();
        crowd.place(1, at(50.0));
        crowd.place(3, at(1.0));
        let after = heard_by(&mut crowd, 0);
        assert_eq!(after[slot], Some(2));
        assert_eq!(after[1 - slot], Some(3));
    }

    #[test]
    fn someone_barely_closer_does_not_take_over() {
        let mut crowd = crowd(&[(1, 1.0), (2, 5.0)]);
        assert_eq!(sorted(&mut crowd), [1, 2]);
        crowd.place(3, at(4.5));
        assert_eq!(sorted(&mut crowd), [1, 2]);
        crowd.place(3, at(2.5));
        assert_eq!(sorted(&mut crowd), [1, 3]);
    }

    #[test]
    fn rooms_blocks_and_mutes_silence() {
        let mut crowd = crowd(&[(1, 1.0), (2, 1.0), (3, 1.0)]);
        crowd.place(1, Place { room: 7, ..at(1.0) });
        crowd.set_blocked(2, 0, true);
        crowd.set_muted(3, true);
        assert_eq!(sorted(&mut crowd), []);
        // Blocks work both ways.
        assert!(!heard_by(&mut crowd, 2).contains(&Some(0)));
        crowd.set_blocked(2, 0, false);
        crowd.set_muted(3, false);
        assert_eq!(sorted(&mut crowd), [2, 3]);
    }

    #[test]
    fn nonsense_positions_are_silent() {
        let mut crowd = crowd(&[(1, f32::NAN), (2, f32::INFINITY), (3, f32::MIN)]);
        assert_eq!(sorted(&mut crowd), []);
    }

    /// Compares the grid with looking at everyone.
    #[test]
    fn a_large_crowd_matches_the_obvious_answer() {
        let mut crowd = Crowd::new(RULES);
        let spot = |id: u32, by: u32| (id.wrapping_mul(by) % 997) as f32 * 0.1 - 50.0;
        let place = |id| Place {
            room: id % 2,
            position: [spot(id, 7919), 0.0, spot(id, 104_729)],
        };
        for id in 0..500 {
            crowd.place(id, place(id));
        }
        for (id, heard) in crowd.assign(|id| id % 3 == 0) {
            let mut expected: Vec<f32> = (0..500)
                .filter(|other| other % 3 == 0 && *other != id && other % 2 == id % 2)
                .map(|other| distance(place(id).position, place(other).position))
                .filter(|distance| *distance <= RULES.range)
                .collect();
            expected.sort_unstable_by(f32::total_cmp);
            expected.truncate(RULES.slots);
            let heard = heard.iter().flatten();
            let mut heard: Vec<f32> = heard
                .map(|turn| distance(place(id).position, place(turn.speaker).position))
                .collect();
            heard.sort_unstable_by(f32::total_cmp);
            assert_eq!(heard, expected);
        }
    }
}
