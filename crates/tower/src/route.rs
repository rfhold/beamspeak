//! How to get somewhere, for those who are not led by keys.

use crate::layout::{Layout, Slot};
use crate::lift::Lift;
use crate::plan::{
    Area, FRONT, GIRTH, LIFT_EDGE, LOBBY_EDGE, Position, ROOM_FRONT, SOFAS, TABLE_RADIUS, door,
    floor_height, is_inside, middle, nearest_floor,
};

/// Where people walk along a floor, as Z. No table is in the way.
const LANE: f32 = 2.0;
/// How far beyond a border to aim.
const BEYOND: f32 = 0.7;
/// How close to tables to get.
const CLEARANCE: f32 = TABLE_RADIUS + GIRTH + 0.15;
/// How far from someone to stand.
const COMPANY: f32 = 1.2;
const CLOSE: f32 = 0.15;

/// What to do next to get somewhere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    /// Walk towards this place, as X and Z.
    Walk([f32; 2]),
    /// Send the lift to this floor.
    Send(usize),
    /// The lift is on its way.
    Wait,
    Arrived,
}

/// `lift` is its height, and `rests` whether it has arrived somewhere. Never
/// interrupts a ride, as others may be on it.
pub fn route(lift: f32, rests: bool, from: Position, to: Position) -> Move {
    let (here, there) = (Area::of(from), Area::of(to));
    let floor = nearest_floor(to[1]);
    let Some(side) = here.side() else {
        let riding_along = there == Area::Lift && to[1] == lift;
        if riding_along || rests && Lift::floor_at(lift) == Some(floor) {
            return walk(from, to);
        }
        return if rests { Move::Send(floor) } else { Move::Wait };
    };
    let own_floor = nearest_floor(from[1]);
    if own_floor == floor && there.side() == Some(side) {
        return walk(from, to);
    }
    if rests && Lift::floor_at(lift) == Some(own_floor) {
        let entry = [side.sign() * (LIFT_EDGE - BEYOND), from[1], LANE];
        return walk(from, if there == Area::Lift { to } else { entry });
    }
    let landing = [side.sign() * (LIFT_EDGE + BEYOND), from[1], LANE];
    match walk(from, landing) {
        Move::Arrived if rests => Move::Send(own_floor),
        Move::Arrived => Move::Wait,
        walk => walk,
    }
}

/// On one floor.
fn walk(from: Position, to: Position) -> Move {
    let (here, there) = (Area::of(from), Area::of(to));
    if here == there {
        if (from[0] - to[0]).hypot(from[2] - to[2]) < CLOSE {
            return Move::Arrived;
        }
        return Move::Walk(around_table(from, [to[0], to[2]]));
    }
    let border = |side: crate::Side, out: f32| Move::Walk([side.sign() * out, LANE]);
    let aim = match (here, there) {
        (Area::Room(side, room), _) => {
            let [x, z] = door(side, room);
            let before = [x, z - 1.0];
            if (from[0] - x).abs() < 0.5 && from[2] > z - 1.3 {
                Move::Walk([x, LANE])
            } else {
                Move::Walk(around_table(from, before))
            }
        }
        (Area::Corridor(side), Area::Room(other, room)) if side == other => {
            let [x, z] = door(side, room);
            let is_before = (from[0] - x).abs() < 0.3;
            Move::Walk([x, if is_before { z - 1.0 } else { LANE }])
        }
        (Area::Corridor(side), _) => border(side, LOBBY_EDGE - BEYOND),
        (Area::Lobby(side), Area::Corridor(other) | Area::Room(other, _)) if side == other => {
            border(side, LOBBY_EDGE + BEYOND)
        }
        (Area::Lobby(side), _) => border(side, LIFT_EDGE - BEYOND),
        (Area::Lift, _) => border(
            there.side().unwrap_or(crate::Side::Left),
            LIFT_EDGE + BEYOND,
        ),
    };
    match aim {
        Move::Walk(aim) => Move::Walk(around_table(from, aim)),
        other => other,
    }
}

/// Where to aim so as not to run into the table on the way.
fn around_table(from: Position, to: [f32; 2]) -> [f32; 2] {
    let Some([x, _, z]) = table(from) else {
        return to;
    };
    let start = [from[0] - x, from[2] - z];
    let way = [to[0] - from[0], to[1] - from[2]];
    let length = way[0].hypot(way[1]);
    if length == 0.0 {
        return to;
    }
    let along = -(start[0] * way[0] + start[1] * way[1]) / (length * length);
    let along = along.clamp(0.0, 1.0);
    let nearest = [start[0] + way[0] * along, start[1] + way[1] * along];
    let distance = nearest[0].hypot(nearest[1]);
    if distance >= CLEARANCE {
        return to;
    }
    let aside = if distance > 0.01 {
        nearest.map(|it| it / distance)
    } else {
        [-way[1] / length, way[0] / length]
    };
    let radius = CLEARANCE + 0.3;
    [x + aside[0] * radius, z + aside[1] * radius]
}

/// The one where someone is.
fn table(at: Position) -> Option<Position> {
    let floor = nearest_floor(at[1]);
    let (side, room) = match Area::of(at) {
        Area::Lobby(side) => (side, None),
        Area::Room(side, room) => (side, Some(room)),
        Area::Lift | Area::Corridor(_) => return None,
    };
    Some(middle(Slot { floor, side }, room))
}

/// Where to stand to be with someone.
pub fn beside(layout: &Layout, person: Position, from: Position) -> Position {
    const SPOTS: usize = 12;
    let spots = (0..SPOTS).map(|spot| {
        let (sin, cos) = (spot as f32 / SPOTS as f32 * std::f32::consts::TAU).sin_cos();
        [
            person[0] + sin * COMPANY,
            person[1],
            person[2] + cos * COMPANY,
        ]
    });
    let distance = |at: &Position| (at[0] - from[0]).hypot(at[2] - from[2]);
    let same_area = |at: &Position| Area::of(*at) == Area::of(person);
    spots
        .filter(|at| same_area(at) && has_room(layout, *at))
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(person)
}

/// Where to stand in a channel: before its table.
pub fn spot(slot: Slot, room: Option<usize>) -> Position {
    let [x, y, z] = middle(slot, room);
    [x, y, z + CLEARANCE + 0.3]
}

/// Whether someone fits there.
fn has_room(layout: &Layout, at: Position) -> bool {
    let [x, y, z] = at;
    let around = [(GIRTH, 0.0), (-GIRTH, 0.0), (0.0, GIRTH), (0.0, -GIRTH)];
    let mut around = around.map(|(dx, dz)| [x + dx, y, z + dz]).into_iter();
    let is_free = |it: Position| Area::of(it) == Area::of(at) && is_inside(layout, it);
    let back = match Area::of(at) {
        Area::Room(..) => crate::plan::BACK,
        Area::Corridor(_) => ROOM_FRONT,
        Area::Lift | Area::Lobby(_) => SOFAS,
    };
    let clear = table(at).is_none_or(|table| (x - table[0]).hypot(z - table[2]) >= CLEARANCE);
    clear && (back + GIRTH..FRONT - GIRTH).contains(&z) && around.all(is_free)
}

/// On the lift, once it is at a floor.
pub fn lift_at(floor: usize, at: Position) -> Position {
    match Area::of(at) {
        Area::Lift => [at[0], floor_height(floor), at[2]],
        _ => [0.0, floor_height(floor), 0.0],
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::layout::tests::tower;
    use crate::plan::{Side, walk};

    /// Goes there in steps, and returns how many seconds it took.
    fn go(layout: &Layout, from: Position, to: Position) -> f32 {
        const STEP: f32 = 0.1;
        let (mut at, mut ride, mut age) = (from, Lift::default(), 60.0);
        for step in 0..3000 {
            let passed = Duration::from_secs_f32(age);
            let height = ride.height(layout, passed);
            at = match route(height, ride.rests(layout, passed), at, to) {
                Move::Arrived => return step as f32 * STEP,
                Move::Wait => walk(layout, |_| true, height, at, [0.0; 2]),
                Move::Send(floor) => {
                    ride = ride.sent(layout, passed, floor);
                    age = 0.0;
                    at
                }
                Move::Walk([x, z]) => {
                    let way = [x - at[0], z - at[2]];
                    let length = way[0].hypot(way[1]);
                    let part = (4.0 * STEP / length).min(1.0);
                    walk(layout, |_| true, height, at, way.map(|it| it * part))
                }
            };
            age += STEP;
        }
        panic!("never got from {from:?} to {to:?}, only to {at:?}");
    }

    #[test]
    fn every_place_can_be_reached_from_every_other() {
        let layout = tower(2, 2);
        let mut places = vec![[0.0, 0.0, 0.0], [2.0, 0.0, -5.0]];
        for slot in layout.slots() {
            for room in [None, Some(0), Some(1)] {
                let [x, y, z] = middle(slot, room);
                places.push(spot(slot, room));
                // Behind the table.
                places.push([x + 0.2, y, z - 1.6]);
            }
            let out = slot.side.sign() * (LOBBY_EDGE + 5.0);
            places.push([out, floor_height(slot.floor), 0.6]);
        }
        for from in places
            .iter()
            .filter(|it| Area::of(**it) != Area::Lift || it[1] == 0.0)
        {
            for to in &places {
                assert!(go(&layout, *from, *to) < 60.0);
            }
        }
    }

    #[test]
    fn company_stands_where_there_is_room() {
        let layout = tower(1, 1);
        let slot = Slot {
            floor: 0,
            side: Side::Right,
        };
        let keys = [
            [0; 32], [1; 32], [2; 32], [3; 32], [4; 32], [5; 32], [6; 32],
        ];
        let mut people = crate::seats(slot, Some(0), &keys);
        people.extend([[4.1, 0.0, 3.9], [0.0; 3], [14.1, 0.0, 0.1]]);
        for person in people {
            let at = beside(&layout, person, [0.0; 3]);
            assert!(has_room(&layout, at), "{person:?} {at:?}");
            let distance = (at[0] - person[0]).hypot(at[2] - person[2]);
            assert!((distance - COMPANY).abs() < 0.01);
            assert_eq!(Area::of(at), Area::of(person));
        }
    }
}
