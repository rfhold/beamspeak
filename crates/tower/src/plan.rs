//! Where everything is, and where one can walk.

use beamspeak_core::Destination;

use crate::layout::{Layout, Slot};
use crate::lift::Lift;

pub const FLOOR_HEIGHT: f32 = 5.0;
/// From the middle of the lift to the lobbies.
pub const LIFT_EDGE: f32 = 4.0;
/// From the middle of the lift to the corridors.
pub const LOBBY_EDGE: f32 = 14.0;
pub const ROOM_WIDTH: f32 = 7.0;
/// Rooms lie behind the corridor, which is on the open side.
pub const FRONT: f32 = 4.0;
pub const ROOM_FRONT: f32 = 0.0;
pub const BACK: f32 = -6.0;
pub const DOOR_WIDTH: f32 = 2.0;
/// Half the width of a person.
pub(crate) const GIRTH: f32 = 0.35;
/// Sofas line the back of lobbies.
pub(crate) const SOFAS: f32 = -4.9;
/// Tables stand in the middle of lobbies and rooms, and people around them.
pub const TABLE_RADIUS: f32 = 0.8;

pub type Position = [f32; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Self; 2] = [Self::Left, Self::Right];

    /// The direction along X that leads there.
    pub fn sign(self) -> f32 {
        match self {
            Self::Left => -1.0,
            Self::Right => 1.0,
        }
    }

    fn of(x: f32) -> Self {
        if x < 0.0 { Self::Left } else { Self::Right }
    }
}

/// Part of a floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Area {
    Lift,
    Lobby(Side),
    Corridor(Side),
    Room(Side, usize),
}

impl Area {
    pub fn of(position: Position) -> Self {
        let [x, _, z] = position;
        let (side, out) = (Side::of(x), x.abs());
        if out < LIFT_EDGE {
            Self::Lift
        } else if out < LOBBY_EDGE {
            Self::Lobby(side)
        } else if z >= ROOM_FRONT {
            Self::Corridor(side)
        } else {
            Self::Room(side, ((out - LOBBY_EDGE) / ROOM_WIDTH) as usize)
        }
    }

    pub fn side(self) -> Option<Side> {
        match self {
            Self::Lift => None,
            Self::Lobby(side) | Self::Corridor(side) | Self::Room(side, _) => Some(side),
        }
    }
}

pub fn floor_height(floor: usize) -> f32 {
    floor as f32 * FLOOR_HEIGHT
}

/// The floor nearest to a height.
pub fn nearest_floor(height: f32) -> usize {
    (height / FLOOR_HEIGHT).round().max(0.0) as usize
}

/// The middle of a room's door, as X and Z.
pub fn door(side: Side, room: usize) -> [f32; 2] {
    let out = LOBBY_EDGE + (room as f32 + 0.5) * ROOM_WIDTH;
    [side.sign() * out, ROOM_FRONT]
}

/// Where people gather: the middle of a lobby or room.
pub fn middle(slot: Slot, room: Option<usize>) -> Position {
    let y = floor_height(slot.floor);
    match room {
        None => [slot.side.sign() * (LIFT_EDGE + LOBBY_EDGE) / 2.0, y, -2.4],
        Some(room) => [door(slot.side, room)[0], y, (ROOM_FRONT + BACK) / 2.0],
    }
}

/// How far a server extends from the middle of the lift.
pub fn site_end(rooms: usize) -> f32 {
    LOBBY_EDGE + rooms as f32 * ROOM_WIDTH
}

/// Walks from `from` by a `step` along X and Z, as far as walls allow. Those
/// on the lift move with it.
///
/// Nobody steps from the lift to a server that `lets_in` says no to.
pub fn walk(
    layout: &Layout,
    lets_in: impl Fn(Slot) -> bool,
    lift: f32,
    from: Position,
    step: [f32; 2],
) -> Position {
    let mut at = from;
    let moved = |at: Position, x: f32, z: f32| [at[0] + x, at[1], at[2] + z];
    // One after the other, so that people slide along walls.
    for [x, z] in [[step[0], 0.0], [0.0, step[1]]] {
        let to = moved(at, x, z);
        let front = moved(to, x.signum() * GIRTH, z.signum() * GIRTH);
        let clear = (x == 0.0 && z == 0.0) || can_pass(layout, &lets_in, lift, at, front);
        if clear && !bumps(at, to) {
            at = to;
        }
    }
    at[1] = match Area::of(at) {
        Area::Lift => lift,
        _ => floor_height(nearest_floor(at[1])),
    };
    at
}

fn can_pass(
    layout: &Layout,
    lets_in: impl Fn(Slot) -> bool,
    lift: f32,
    from: Position,
    to: Position,
) -> bool {
    if !(BACK..=FRONT).contains(&to[2]) {
        return false;
    }
    let (here, there) = (Area::of(from), Area::of(to));
    let floor = match here {
        Area::Lift => Lift::floor_at(lift),
        _ => Some(nearest_floor(from[1])),
    };
    let site = |side| {
        let slot = Slot {
            floor: floor?,
            side,
        };
        layout.site(slot)
    };
    let exists = match there.side() {
        None => true,
        Some(side) => site(side).is_some_and(|site| to[0].abs() < site_end(site.rooms.len())),
    };
    let admitted = |side| floor.is_some_and(|floor| lets_in(Slot { floor, side }));
    match (here, there) {
        (Area::Lift, Area::Lobby(side)) => exists && to[2] > SOFAS && admitted(side),
        (Area::Lobby(_), Area::Lobby(_)) => exists && to[2] > SOFAS,
        // Out on the lift there is only the platform.
        (Area::Lift, Area::Lift) => true,
        (Area::Lobby(_), Area::Lift) => Lift::floor_at(lift) == floor,
        (Area::Lobby(_), Area::Corridor(_)) | (Area::Corridor(_), Area::Lobby(_)) => exists,
        (Area::Corridor(side), Area::Room(_, room))
        | (Area::Room(side, room), Area::Corridor(_)) => {
            let off = (to[0] - door(side, room)[0]).abs();
            exists && off <= DOOR_WIDTH / 2.0
        }
        _ => here == there && exists,
    }
}

/// Whether a step leads into a table.
fn bumps(from: Position, to: Position) -> bool {
    let floor = nearest_floor(from[1]);
    let (side, room) = match Area::of(to) {
        Area::Lobby(side) => (side, None),
        Area::Room(side, room) => (side, Some(room)),
        Area::Lift | Area::Corridor(_) => return false,
    };
    let table = middle(Slot { floor, side }, room);
    let distance = |at: Position| (at[0] - table[0]).hypot(at[2] - table[2]);
    distance(to) < TABLE_RADIUS + GIRTH && distance(to) < distance(from)
}

/// Whether there is something to stand on. Rearranging the tower can take it
/// away.
pub fn is_inside(layout: &Layout, at: Position) -> bool {
    let floor = nearest_floor(at[1]);
    Area::of(at).side().is_none_or(|side| {
        let site = layout.site(Slot { floor, side });
        site.is_some_and(|site| at[0].abs() < site_end(site.rooms.len()))
    })
}

/// Where a channel is: its server, and which room unless it is the lobby.
pub fn locate(layout: &Layout, destination: &Destination) -> Option<(Slot, Option<usize>)> {
    layout.sites().find_map(|(slot, site)| {
        if site.url != destination.url {
            return None;
        }
        if site.lobby == destination.channel {
            return Some((slot, None));
        }
        let mut rooms = site.rooms.iter();
        let room = rooms.position(|room| *room == destination.channel)?;
        Some((slot, Some(room)))
    })
}

/// Where people in a channel stand who are not in the tower themselves. They
/// surround the table, and keep their places as others come and go if
/// possible. All clients place them alike.
pub fn seats<'a>(
    slot: Slot,
    room: Option<usize>,
    people: impl IntoIterator<Item = &'a [u8; 32]>,
) -> Vec<Position> {
    const RINGS: [(usize, f32); 3] = [(7, 1.5), (10, 2.15), (13, 2.8)];
    let count: usize = RINGS.iter().map(|(seats, _)| seats).sum();
    let [x, y, z] = middle(slot, room);
    let mut taken = vec![false; count];
    let place = |key: &'a [u8; 32]| {
        let wanted = usize::from(key[0]) % RINGS[0].0;
        let mut seats = (0..count).map(|step| (wanted + step) % count);
        // Beyond this many, people share.
        let seat = seats.find(|seat| !taken[*seat]).unwrap_or(wanted);
        taken[seat] = true;
        let (mut index, mut ring) = (seat, 0);
        while index >= RINGS[ring].0 {
            index -= RINGS[ring].0;
            ring += 1;
        }
        let (seats, radius) = RINGS[ring];
        let turn = (index as f32 + 0.5 * ring as f32) / seats as f32;
        let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
        [x + radius * sin, y, z + radius * cos]
    };
    people.into_iter().map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::tower;

    /// Walks in small steps, as people do.
    fn go(layout: &Layout, lift: f32, mut at: Position, by: [f32; 2]) -> Position {
        for _ in 0..100 {
            at = walk(layout, |_| true, lift, at, by.map(|it| it / 100.0));
        }
        at
    }

    #[test]
    fn servers_can_be_closed_to_someone_on_the_lift_but_not_trap_them() {
        let layout = tower(1, 1);
        let go = |mut at: Position, x: f32| {
            for _ in 0..100 {
                let lets_in = |slot: Slot| slot.side == Side::Left;
                at = walk(&layout, lets_in, 0.0, at, [x / 100.0, 0.0]);
            }
            Area::of(at)
        };
        let middle = [0.0, 0.0, 2.0];
        assert_eq!(go(middle, -8.0), Area::Lobby(Side::Left));
        assert_eq!(go(middle, 8.0), Area::Lift);
        assert_eq!(go([8.0, 0.0, 2.0], -8.0), Area::Lift);
    }

    #[test]
    fn from_the_lift_to_a_room_and_no_further() {
        let layout = tower(2, 2);
        let up = floor_height(1);
        let lobby = go(&layout, up, [0.0, up, 2.0], [10.0, 0.0]);
        assert_eq!(Area::of(lobby), Area::Lobby(Side::Right));
        assert_eq!(lobby[1], up);
        let [x, z] = door(Side::Right, 0);
        let outside = go(&layout, up, lobby, [x - lobby[0], 0.0]);
        assert_eq!(Area::of(outside), Area::Corridor(Side::Right));
        let inside = go(&layout, up, outside, [0.0, z - 1.0 - outside[2]]);
        assert_eq!(Area::of(inside), Area::Room(Side::Right, 0));
        // The walls between rooms, at the back and at the end of the floor.
        let wall = go(&layout, up, inside, [20.0, 0.0]);
        assert_eq!(Area::of(wall), Area::Room(Side::Right, 0));
        assert!(go(&layout, up, wall, [0.0, -20.0])[2] > BACK);
        assert!(go(&layout, up, outside, [50.0, 0.0])[0] < site_end(2));
        // Beside the door.
        let beside = go(&layout, up, outside, [2.0, 0.0]);
        let stopped = go(&layout, up, beside, [0.0, -9.0]);
        assert_eq!(Area::of(stopped), Area::Corridor(Side::Right));
    }

    #[test]
    fn nobody_falls_down_the_shaft() {
        let mut layout = tower(3, 0);
        layout.floors[1].left = None;
        let up = floor_height(1);
        let waiting = [5.0, up, 0.0];
        // Only when the lift is there.
        assert!(go(&layout, 0.0, waiting, [-5.0, 0.0])[0] > LIFT_EDGE);
        assert!(go(&layout, up, waiting, [-5.0, 0.0])[0] < 1.0);
        for (lift, by) in [(up + 2.0, 9.0), (up + 2.0, -9.0), (up, -9.0)] {
            let at = go(&layout, lift, [0.0, up, 0.0], [by, 0.0]);
            assert!(at[0].abs() < LIFT_EDGE);
            assert_eq!(at[1], lift);
        }
    }

    #[test]
    fn tables_are_in_the_way() {
        let layout = tower(1, 1);
        let table = middle(
            Slot {
                floor: 0,
                side: Side::Right,
            },
            None,
        );
        let at = go(&layout, 0.0, [table[0], 0.0, 3.0], [0.0, -9.0]);
        assert!(at[2] - table[2] >= TABLE_RADIUS);
    }

    #[test]
    fn sofas_cannot_be_entered_from_the_lift() {
        let layout = tower(1, 0);
        let behind = go(&layout, 0.0, [0.0, 0.0, -5.6], [9.0, 0.0]);
        assert_eq!(Area::of(behind), Area::Lift);
    }

    #[test]
    fn guests_have_their_own_seats_and_keep_them() {
        let slot = Slot {
            floor: 1,
            side: Side::Left,
        };
        let keys: Vec<[u8; 32]> = (0..60_u8).map(|key| [key.wrapping_mul(7); 32]).collect();
        for room in [None, Some(1)] {
            let alone = seats(slot, room, &keys[..1])[0];
            let all = seats(slot, room, &keys);
            assert_eq!(all[0], alone);
            for (index, a) in all[..30].iter().enumerate() {
                assert_eq!(Area::of(*a), Area::of(middle(slot, room)));
                assert!(a[2] > BACK && a[2] < FRONT);
                for b in &all[..index] {
                    assert!((a[0] - b[0]).hypot(a[2] - b[2]) > 0.55);
                }
            }
        }
    }
}
