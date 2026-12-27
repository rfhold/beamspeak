//! Lets those who may rearrange the tower drag servers and rooms around.

use beamspeak_tower::{
    BACK, FLOOR_HEIGHT, FRONT, LIFT_EDGE, LOBBY_EDGE, Layout, ROOM_FRONT, ROOM_WIDTH, Side, Slot,
    door, floor_height, site_end,
};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;

use crate::look::{MUTED, YOU};
use crate::world::{Client, Tower};

pub fn plugin(app: &mut App) {
    app.init_resource::<Arranging>().add_systems(
        Update,
        (point, drag).chain().run_if(|it: Res<Arranging>| it.on),
    );
}

#[derive(Resource, Default)]
pub struct Arranging {
    on: bool,
    held: Option<Thing>,
    under_cursor: Option<Thing>,
}

impl Arranging {
    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn toggle(&mut self) {
        self.on = !self.on;
        self.held = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Thing {
    /// A place for a server, picked by its lobby.
    Server(Slot),
    Room(Slot, usize),
}

impl Thing {
    /// The first of all things that a line of sight meets.
    fn seen(layout: &Layout, ray: Ray3d) -> Option<Self> {
        let sides = [Side::Left, Side::Right];
        let slots =
            (0..layout.floors.len()).flat_map(|floor| sides.map(|side| Slot { floor, side }));
        let things = slots.flat_map(|slot| {
            let rooms = layout.site(slot).map_or(0, |site| site.rooms.len());
            let rooms = (0..rooms).map(move |room| Self::Room(slot, room));
            std::iter::once(Self::Server(slot)).chain(rooms)
        });
        let hits = things.filter_map(|thing| Some((distance(ray, thing.space())?, thing)));
        let nearest = hits.min_by(|(a, _), (b, _)| a.total_cmp(b));
        nearest.map(|(_, thing)| thing)
    }

    /// Two corners of where to point at to mean this: a lobby, or a room with
    /// its part of the corridor.
    fn space(self) -> [Vec3; 2] {
        let (slot, from, to) = match self {
            Self::Server(slot) => (slot, LIFT_EDGE, LOBBY_EDGE),
            Self::Room(slot, room) => {
                let middle = door(slot.side, room)[0].abs();
                (slot, middle - ROOM_WIDTH / 2.0, middle + ROOM_WIDTH / 2.0)
            }
        };
        let (a, b) = (slot.side.sign() * from, slot.side.sign() * to);
        let bottom = floor_height(slot.floor);
        [
            Vec3::new(a.min(b), bottom, BACK),
            Vec3::new(a.max(b), bottom + FLOOR_HEIGHT, FRONT),
        ]
    }

    /// Whether there is anything to pick up.
    fn is_there(self, layout: &Layout) -> bool {
        match self {
            Self::Server(slot) | Self::Room(slot, _) => layout.site(slot).is_some(),
        }
    }

    /// The tower after dropping this on another thing, if that means
    /// anything.
    fn dropped_on(self, other: Self, layout: &Layout) -> Option<Layout> {
        let mut layout = layout.clone();
        match (self, other) {
            (Self::Server(from), Self::Server(to)) => layout.swap(from, to),
            (Self::Room(slot, from), Self::Room(there, to)) if slot == there => {
                layout.move_room(slot, from, to);
            }
            _ => return None,
        }
        Some(layout)
    }

    fn outline(self, layout: &Layout) -> Transform {
        let (slot, from, to, back) = match self {
            Self::Server(slot) => {
                let rooms = layout.site(slot).map_or(0, |site| site.rooms.len());
                (slot, LIFT_EDGE, site_end(rooms), BACK)
            }
            Self::Room(slot, room) => {
                let middle = door(slot.side, room)[0].abs();
                let half = ROOM_WIDTH / 2.0;
                (slot, middle - half, middle + half, BACK)
            }
        };
        let front = match self {
            Self::Server(_) => FRONT,
            Self::Room(..) => ROOM_FRONT,
        };
        let height = FLOOR_HEIGHT - 0.4;
        Transform::from_xyz(
            slot.side.sign() * (from + to) / 2.0,
            floor_height(slot.floor) + height / 2.0,
            (front + back) / 2.0,
        )
        .with_scale(Vec3::new(to - from - 0.2, height, front - back))
    }
}

/// How far along a ray this box begins, if the ray meets it.
fn distance(ray: Ray3d, [low, high]: [Vec3; 2]) -> Option<f32> {
    let speed = ray.direction.recip();
    let (a, b) = ((low - ray.origin) * speed, (high - ray.origin) * speed);
    let (enter, leave) = (a.min(b).max_element(), a.max(b).min_element());
    (enter <= leave && leave >= 0.0).then_some(enter)
}

fn point(
    tower: Res<Tower>,
    mut arranging: ResMut<Arranging>,
    window: Single<&Window>,
    camera: Single<(&Camera, &GlobalTransform)>,
) {
    let (camera, eye) = *camera;
    arranging.under_cursor = window.cursor_position().and_then(|cursor| {
        let ray = camera.viewport_to_world(eye, cursor).ok()?;
        Thing::seen(&tower.layout, ray)
    });
}

fn drag(
    client: NonSend<Client>,
    tower: Res<Tower>,
    mut arranging: ResMut<Arranging>,
    mouse: Res<ButtonInput<MouseButton>>,
    buttons: Query<&Hovered>,
    mut gizmos: Gizmos,
) {
    let under_cursor = arranging.under_cursor;
    let on_button = buttons.iter().any(|it| it.get());
    if mouse.just_pressed(MouseButton::Left) && !on_button {
        arranging.held = under_cursor.filter(|it| it.is_there(&tower.layout));
    }
    let held = arranging.held;
    let changed = held
        .zip(under_cursor)
        .and_then(|(held, other)| held.dropped_on(other, &tower.layout));
    if mouse.just_released(MouseButton::Left) {
        arranging.held = None;
        if let Some(layout) = changed.filter(|layout| *layout != tower.layout) {
            tower.rearrange(&client, &layout);
        }
        return;
    }
    if let Some(held) = held {
        gizmos.cube(held.outline(&tower.layout), YOU);
    }
    if let Some(other) = under_cursor.filter(|it| Some(*it) != held) {
        let color = if changed.is_some() { YOU } else { MUTED };
        if held.is_none() && other.is_there(&tower.layout) || changed.is_some() {
            gizmos.cube(other.outline(&tower.layout), color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_moves_servers_and_rooms() {
        let layout = r#"{"floors": [
            {"left": {"name": "a", "url": "wss://a", "rooms": ["x", "y"]}},
            {"right": {"name": "b", "url": "wss://b"}}
        ]}"#;
        let layout = Layout::parse(layout.as_bytes()).unwrap();
        let look = |from: Vec3, to: Vec3| {
            Thing::seen(&layout, Ray3d::new(from, Dir3::new(to - from).unwrap()))
        };
        let at = |x, floor| {
            let to = Vec3::new(x, floor_height(floor) + 1.0, 0.0);
            look(to + Vec3::Z * 50.0, to)
        };
        let slot = |floor, side| Slot { floor, side };
        let a = at(-9.0, 0).unwrap();
        assert_eq!(a, Thing::Server(slot(0, Side::Left)));
        assert_eq!(at(0.0, 0), None);
        assert_eq!(at(9.0, 2), None);
        assert_eq!(at(-LOBBY_EDGE - 20.0, 0), None);

        let empty = at(9.0, 0).unwrap();
        assert!(!empty.is_there(&layout));
        let moved = a.dropped_on(empty, &layout).unwrap();
        assert_eq!(moved.floors[0].left, None);
        assert_eq!(moved.floors[0].right.as_ref().unwrap().name, "a");

        let first = at(-LOBBY_EDGE - 1.0, 0).unwrap();
        let second = at(-LOBBY_EDGE - ROOM_WIDTH - 1.0, 0).unwrap();
        let moved = first.dropped_on(second, &layout).unwrap();
        assert_eq!(moved.floors[0].left.as_ref().unwrap().rooms, ["y", "x"]);
        assert_eq!(first.dropped_on(a, &layout), None);
    }
}
