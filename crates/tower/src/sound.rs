//! Who hears whom, and so which channels to visit.

use std::collections::BTreeMap;

use beamspeak_core::Destination;
use beamspeak_voice::proximity::{Falloff, Hearing, Pose};

use crate::layout::{Layout, Slot};
use crate::plan::{
    Area, FLOOR_HEIGHT, FRONT, LIFT_EDGE, LOBBY_EDGE, Position, door, floor_height, middle,
};

/// From the lift one hears the lobbies on its floor, and those above and
/// below. They fade on the way into a corridor, those on other floors first.
/// Rooms can be heard near their door.
pub const HEARING: Hearing = Hearing {
    falloff: Falloff {
        near: 4.0,
        far: 30.0,
    },
    walls,
};

/// Meters between full sound and none.
type Fade = [f32; 2];
const DOOR: Fade = [1.5, 6.0];
const BETWEEN_FLOORS: Fade = [FLOOR_HEIGHT + 0.5, FLOOR_HEIGHT * 1.5];
/// Into the corridor.
const OTHER_FLOORS: Fade = [0.0, 2.5];
const OTHER_SIDE: Fade = [0.0, 7.0];
/// Connecting takes a moment, so it begins this far before anything is heard.
const AHEAD: f32 = 1.5;
/// How much further it takes to disconnect, so that pacing back and forth
/// does not keep reconnecting.
const LINGER: f32 = 0.8;

fn fade([full, none]: Fade, at: f32) -> f32 {
    ((none - at) / (none - full)).clamp(0.0, 1.0)
}

/// How much of a voice gets from one place to another, besides distance.
fn walls(a: Position, b: Position) -> f32 {
    let climb = (a[1] - b[1]).abs();
    let (area_a, area_b) = (Area::of(a), Area::of(b));
    match (area_a, area_b) {
        (Area::Room(..), Area::Room(..)) => f32::from(area_a == area_b && climb < 1.0),
        (Area::Room(side, room), _) => through_door(side, room, climb, b),
        (_, Area::Room(side, room)) => through_door(side, room, climb, a),
        _ => {
            let sides = [area_a, area_b].map(Area::side);
            let across = matches!(sides, [Some(a), Some(b)] if a != b);
            let corridor = if climb > 1.0 {
                OTHER_FLOORS
            } else if across {
                OTHER_SIDE
            } else {
                return 1.0;
            };
            let open = |at: Position| fade(corridor, at[0].abs() - LOBBY_EDGE);
            fade(BETWEEN_FLOORS, climb) * open(a) * open(b)
        }
    }
}

fn through_door(side: crate::Side, room: usize, climb: f32, outside: Position) -> f32 {
    if climb > 1.0 {
        return 0.0;
    }
    fade(DOOR, to_door(side, room, outside))
}

fn to_door(side: crate::Side, room: usize, at: Position) -> f32 {
    let [x, z] = door(side, room);
    (at[0] - x).hypot(at[2] - z)
}

/// Whether people at these places can hear each other, unless they are quiet.
pub fn in_earshot(a: Position, b: Position) -> bool {
    let gains = HEARING.gains(&Pose::at(a), b);
    gains.left + gains.right > 0.02
}

/// The channels to be connected to at a place, and how loud to be heard in
/// each. `now` are those already connected.
pub fn visits(
    layout: &Layout,
    at: Position,
    now: &BTreeMap<Destination, f32>,
) -> BTreeMap<Destination, f32> {
    let mut visits = BTreeMap::new();
    for (slot, site) in layout.sites() {
        let climb = (at[1] - floor_height(slot.floor)).abs();
        if climb > BETWEEN_FLOORS[1] + AHEAD + LINGER {
            continue;
        }
        let mut add = |channel: &str, room: Option<usize>| {
            let destination = site.destination(channel);
            let margin = if now.contains_key(&destination) {
                AHEAD + LINGER
            } else {
                AHEAD
            };
            if is_near(slot, room, at, margin) {
                visits.insert(destination, loudness(slot, room, at));
            }
        };
        add(&site.lobby, None);
        for (index, room) in site.rooms.iter().enumerate() {
            add(room, Some(index));
        }
    }
    visits
}

fn is_near(slot: Slot, room: Option<usize>, at: Position, margin: f32) -> bool {
    let area = Area::of(at);
    let climb = (at[1] - floor_height(slot.floor)).abs();
    let level = climb < 1.0;
    let here = level && area.side() == Some(slot.side);
    if let Some(room) = room {
        // Riding past at speed does not count.
        return here
            && (area == Area::Room(slot.side, room)
                || !matches!(area, Area::Room(..))
                    && to_door(slot.side, room, at) < DOOR[1] + margin);
    }
    let limit = if level { OTHER_SIDE } else { OTHER_FLOORS };
    let open = !matches!(area, Area::Room(..)) && at[0].abs() - LOBBY_EDGE < limit[1] + margin;
    here || open && climb < BETWEEN_FLOORS[1] + margin
}

/// People there have no positions, so this counts from their edge.
fn loudness(slot: Slot, room: Option<usize>, at: Position) -> f32 {
    let mut nearest = middle(slot, room);
    if room.is_none() {
        let out = at[0] * slot.side.sign();
        nearest[0] = slot.side.sign() * out.clamp(LIFT_EDGE, LOBBY_EDGE - 0.01);
        nearest[2] = at[2].min(FRONT);
    } else if let Area::Room(..) = Area::of(at) {
        nearest = at;
    }
    let squares = at.iter().zip(nearest).map(|(a, b)| (a - b) * (a - b));
    HEARING.falloff.volume(squares.sum::<f32>().sqrt()) * walls(at, nearest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::tower;
    use crate::plan::Side;

    fn names(layout: &Layout, at: Position) -> Vec<String> {
        let visits = visits(layout, at, &BTreeMap::new()).into_keys();
        visits
            .map(|it| {
                let host = it.url.trim_start_matches("ws://");
                let host = host.trim_end_matches(".example");
                format!("{host} {}", it.channel)
            })
            .collect()
    }

    fn lobbies(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| format!("{name} lobby")).collect()
    }

    fn up(floor: usize) -> f32 {
        floor_height(floor)
    }

    /// How loud someone in the middle of a lobby or room is.
    fn heard(at: Position, floor: usize, side: Side, room: Option<usize>) -> f32 {
        let gains = HEARING.gains(&Pose::at(at), middle(Slot { floor, side }, room));
        gains.left.hypot(gains.right)
    }

    #[test]
    fn six_lobbies_can_be_heard_from_the_lift_and_from_a_lobby() {
        let layout = tower(7, 3);
        let six = lobbies(&["l2", "l3", "l4", "r2", "r3", "r4"]);
        for x in [0.0, 9.0] {
            let at = [x, up(3), 0.0];
            assert_eq!(names(&layout, at), six);
            for floor in 0..7 {
                for side in Side::BOTH {
                    let audible = heard(at, floor, side, None) > 0.02;
                    assert_eq!(audible, (2..=4).contains(&floor), "{x} {floor} {side:?}");
                }
            }
        }
        // Between floors, some fade out as others fade in.
        let between = [0.0, up(3) + FLOOR_HEIGHT / 2.0, 0.0];
        assert!(names(&layout, between).len() <= 8);
        assert_eq!(heard(between, 2, Side::Left, None), 0.0);
        assert!(heard(between, 4, Side::Left, None) > 0.1);
    }

    #[test]
    fn corridors_leave_other_floors_behind_first() {
        let layout = tower(3, 4);
        let corridor = |depth: f32| [LOBBY_EDGE + depth, up(1), 2.0];
        let entering = corridor(3.0);
        assert_eq!(heard(entering, 2, Side::Right, None), 0.0);
        assert!(heard(entering, 1, Side::Left, None) > 0.01);
        let further = corridor(10.0);
        assert_eq!(heard(further, 1, Side::Left, None), 0.0);
        assert!(heard(further, 1, Side::Right, None) > 0.05);
        let expected = ["r1 lobby", "r1 room0", "r1 room1"];
        assert_eq!(names(&layout, further), expected);
    }

    #[test]
    fn rooms_are_heard_near_their_door_and_keep_out_the_rest() {
        let layout = tower(3, 4);
        let [x, z] = door(Side::Left, 1);
        let passing = [x, up(1), z + 1.5];
        assert!(heard(passing, 1, Side::Left, Some(1)) > 0.3);
        assert_eq!(heard(passing, 1, Side::Left, Some(3)), 0.0);
        assert_eq!(heard(passing, 2, Side::Left, Some(1)), 0.0);

        let inside = middle(
            Slot {
                floor: 1,
                side: Side::Left,
            },
            Some(1),
        );
        assert_eq!(heard(inside, 1, Side::Left, Some(0)), 0.0);
        assert_eq!(heard(inside, 1, Side::Left, None), 0.0);
        assert_eq!(names(&layout, inside), ["l1 lobby", "l1 room1"]);
        let visits = visits(&layout, inside, &BTreeMap::new());
        let volumes: Vec<f32> = visits.into_values().collect();
        assert_eq!(volumes, [0.0, 1.0]);
    }

    #[test]
    fn both_hear_each_other_alike() {
        let spots: Vec<Position> = (0..400_u32)
            .map(|i| {
                let part = |by: u32| (i.wrapping_mul(by) % 101) as f32 / 101.0;
                [
                    part(7919) * 80.0 - 40.0,
                    part(104_729) * 12.0,
                    part(31) * 10.0 - 6.0,
                ]
            })
            .collect();
        for a in &spots {
            for b in &spots {
                assert_eq!(walls(*a, *b), walls(*b, *a));
            }
        }
    }

    #[test]
    fn pacing_at_the_edge_does_not_reconnect() {
        let layout = tower(3, 4);
        let door = door(Side::Right, 2)[0];
        let edge = |x: f32| [door - DOOR[1] - AHEAD + x, up(1), 0.5];
        let near = visits(&layout, edge(0.2), &BTreeMap::new());
        let room = near.keys().find(|it| it.channel == "room2").unwrap();
        assert!(!visits(&layout, edge(-0.3), &BTreeMap::new()).contains_key(room));
        assert!(visits(&layout, edge(-0.3), &near).contains_key(room));
        assert!(!visits(&layout, edge(-1.5), &near).contains_key(room));
    }
}
