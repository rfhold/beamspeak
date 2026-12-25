//! The tower itself, furnished. It has no front, like a doll's house.

use std::collections::HashSet;

use beamspeak_tower as tower;
use beamspeak_tower::{
    BACK, DOOR_WIDTH, FLOOR_HEIGHT, FRONT, LIFT_EDGE, LOBBY_EDGE, ROOM_FRONT, ROOM_WIDTH, Side,
    Site, Slot, TABLE_RADIUS, floor_height, middle, site_end,
};
use bevy::prelude::*;

use crate::labels::Label;
use crate::look::{RED, Shapes, TEXT, glass, glowing, matte, part, site_hue};
use crate::world::{Access, Player, Tower};

const SLAB: f32 = 0.3;
const WALL: f32 = 0.12;
const CEILING: f32 = FLOOR_HEIGHT - SLAB;
const DEPTH: f32 = FRONT - BACK;
/// The middle between front and back.
const CENTER: f32 = (FRONT + BACK) / 2.0;
/// Floors further away than this are not there, and lamps are off.
const FLOORS_IN_VIEW: usize = 6;
const LAMPS_IN_VIEW: usize = 2;

pub fn plugin(app: &mut App) {
    app.init_resource::<Paints>()
        .add_systems(Startup, build_surroundings)
        .add_systems(
            Update,
            (
                build_floors.run_if(view_changes),
                build_lift.run_if(resource_changed::<Tower>),
                build_barriers
                    .run_if(resource_changed::<Tower>.or_else(resource_changed::<Access>)),
                move_platform,
                hide_distant_lamps,
            )
                .chain(),
        );
}

/// One server's half of a floor.
#[derive(Component)]
struct Floor(usize);

#[derive(Component)]
struct LiftPart;

/// Keeps the user out of a server.
#[derive(Component)]
struct Barrier;

#[derive(Component)]
struct Lamp(usize);

#[derive(Component)]
struct Platform;

/// Materials that all servers share.
#[derive(Resource)]
struct Paints {
    concrete: Handle<StandardMaterial>,
    plaster: Handle<StandardMaterial>,
    oak: Handle<StandardMaterial>,
    walnut: Handle<StandardMaterial>,
    dark: Handle<StandardMaterial>,
    glass: Handle<StandardMaterial>,
    leaves: Handle<StandardMaterial>,
    pot: Handle<StandardMaterial>,
    lamp: Handle<StandardMaterial>,
    platform: Handle<StandardMaterial>,
    rim: Handle<StandardMaterial>,
    barrier: Handle<StandardMaterial>,
    /// Tints whatever is behind it.
    tint: Handle<StandardMaterial>,
}

impl FromWorld for Paints {
    fn from_world(world: &mut World) -> Self {
        let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
        Self {
            concrete: materials.add(matte(Color::srgb(0.23, 0.25, 0.30))),
            plaster: materials.add(matte(Color::srgb(0.70, 0.68, 0.65))),
            oak: materials.add(matte(Color::srgb(0.55, 0.42, 0.30))),
            walnut: materials.add(matte(Color::srgb(0.30, 0.20, 0.14))),
            dark: materials.add(matte(Color::srgb(0.07, 0.08, 0.10))),
            glass: materials.add(glass(Color::srgba(0.70, 0.85, 1.0, 0.13))),
            leaves: materials.add(matte(Color::srgb(0.22, 0.42, 0.24))),
            pot: materials.add(matte(Color::srgb(0.78, 0.75, 0.70))),
            lamp: materials.add(glowing(Color::srgb(1.0, 0.86, 0.66), 5.0)),
            platform: materials.add(matte(Color::srgb(0.38, 0.41, 0.48))),
            rim: materials.add(glowing(Color::srgb(0.94, 0.70, 0.30), 4.0)),
            barrier: materials.add(StandardMaterial {
                emissive: RED.to_linear() * 2.0,
                ..glass(RED.with_alpha(0.45))
            }),
            tint: materials.add(StandardMaterial {
                unlit: true,
                ..glass(RED.with_alpha(0.18))
            }),
        }
    }
}

/// Materials in one server's color.
struct Accent {
    color: Color,
    wall: Handle<StandardMaterial>,
    carpet: Handle<StandardMaterial>,
    fabric: Handle<StandardMaterial>,
    light: Handle<StandardMaterial>,
}

impl Accent {
    fn new(site: &Site, materials: &mut Assets<StandardMaterial>) -> Self {
        let color = |saturation, lightness| Color::hsl(site_hue(&site.name), saturation, lightness);
        Self {
            color: color(0.6, 0.75),
            wall: materials.add(matte(color(0.25, 0.42))),
            carpet: materials.add(matte(color(0.22, 0.27))),
            fabric: materials.add(matte(color(0.38, 0.45))),
            light: materials.add(glowing(color(0.75, 0.6), 3.0)),
        }
    }
}

/// Puts things on one floor.
struct Builder<'a, 'w, 's> {
    parent: &'a mut ChildSpawnerCommands<'w>,
    shapes: &'s Shapes,
    paints: &'s Paints,
    accent: Accent,
    slot: Slot,
}

type Paint = Handle<StandardMaterial>;

impl Builder<'_, '_, '_> {
    fn put(&mut self, mesh: &Handle<Mesh>, size: [f32; 3], at: [f32; 3], paint: &Paint) {
        self.parent.spawn(part(mesh, size, at, paint));
    }

    fn block(&mut self, size: [f32; 3], at: [f32; 3], paint: &Paint) {
        self.put(&self.shapes.block.clone(), size, at, paint);
    }

    /// Stands on `at`.
    fn cylinder(&mut self, diameter: f32, height: f32, at: [f32; 3], paint: &Paint) {
        let at = [at[0], at[1] + height / 2.0, at[2]];
        let mesh = self.shapes.cylinder.clone();
        self.put(&mesh, [diameter, height, diameter], at, paint);
    }

    fn plant(&mut self, x: f32, z: f32) {
        let paints = self.paints;
        self.cylinder(0.5, 0.45, [x, 0.0, z], &paints.pot);
        let ball = self.shapes.ball.clone();
        for (dx, y, dz, size) in [
            (0.0, 0.95, 0.0, 0.9),
            (0.18, 1.35, 0.05, 0.65),
            (-0.15, 1.6, -0.05, 0.5),
        ] {
            let size = [size, size * 1.1, size];
            self.put(&ball, size, [x + dx, y, z + dz], &paints.leaves);
        }
    }

    fn lamp(&mut self, x: f32, z: f32, light: bool) {
        const HEIGHT: f32 = 4.0;
        let paints = self.paints;
        let cord = CEILING - HEIGHT;
        self.cylinder(0.03, cord, [x, HEIGHT, z], &paints.dark);
        let ball = self.shapes.ball.clone();
        self.put(&ball, [0.55, 0.4, 0.55], [x, HEIGHT, z], &paints.lamp);
        if light {
            self.parent.spawn((
                Lamp(self.slot.floor),
                PointLight {
                    color: Color::srgb(1.0, 0.84, 0.64),
                    intensity: 520_000.0,
                    range: 11.0,
                    ..default()
                },
                Transform::from_xyz(x, HEIGHT - 0.5, z),
            ));
        }
    }

    fn sign(&mut self, text: &str, size: f32, color: Color, at: [f32; 3]) {
        self.parent.spawn((
            Label::sign(text, size, color),
            Transform::from_translation(at.into()),
        ));
    }

    fn shell(&mut self, end: f32) {
        let (sign, paints) = (self.slot.side.sign(), self.paints);
        let (width, x) = (end - LIFT_EDGE, sign * (LIFT_EDGE + end) / 2.0);
        self.block(
            [width, SLAB, DEPTH],
            [x, -SLAB / 2.0, CENTER],
            &paints.concrete,
        );
        self.block([width, 0.08, DEPTH], [x, CEILING, CENTER], &paints.concrete);
        let height = CEILING;
        let wall = [width, height, WALL];
        self.block(wall, [x, height / 2.0, BACK - WALL / 2.0], &paints.plaster);
        let side = [WALL, height, DEPTH];
        let at = [sign * (end + WALL / 2.0), height / 2.0, CENTER];
        self.block(side, at, &paints.plaster);
        // The front is only a railing.
        self.block([width, 0.95, 0.04], [x, 0.5, FRONT], &paints.glass);
        self.block([width, 0.05, 0.07], [x, 1.0, FRONT], &paints.dark);
        let light = self.accent.light.clone();
        self.block([width, 0.05, 0.03], [x, -SLAB / 2.0, FRONT + 0.02], &light);
    }

    fn lobby(&mut self, site: &Site) {
        let (sign, paints) = (self.slot.side.sign(), self.paints);
        let [x, _, z] = middle(self.slot, None);
        let width = LOBBY_EDGE - LIFT_EDGE;
        self.block([width, 0.02, DEPTH], [x, 0.01, CENTER], &paints.oak);
        let (wall, carpet, fabric) = (
            self.accent.wall.clone(),
            self.accent.carpet.clone(),
            self.accent.fabric.clone(),
        );
        self.block(
            [width, CEILING, 0.04],
            [x, CEILING / 2.0, BACK + 0.02],
            &wall,
        );
        self.cylinder(6.4, 0.03, [x, 0.01, z], &carpet);
        self.cylinder(2.0 * TABLE_RADIUS, 0.06, [x, 0.42, z], &paints.walnut);
        self.cylinder(0.3, 0.42, [x, 0.0, z], &paints.dark);
        self.cylinder(0.22, 0.2, [x + 0.25, 0.48, z], &paints.pot);
        for dx in [-2.1, 2.1] {
            self.block([3.4, 0.42, 0.85], [x + dx, 0.24, BACK + 0.6], &fabric);
            self.block([3.4, 0.5, 0.25], [x + dx, 0.68, BACK + 0.28], &fabric);
            for end in [-1.6, 1.6] {
                let arm = [x + dx + end, 0.4, BACK + 0.6];
                self.block([0.22, 0.62, 0.85], arm, &fabric);
            }
        }
        self.plant(sign * (LOBBY_EDGE - 0.6), BACK + 0.6);
        self.plant(sign * (LIFT_EDGE + 0.6), BACK + 0.6);
        self.lamp(x, z, true);
        let accent = self.accent.color;
        self.sign(&site.name, 0.85, accent, [x, 2.3, BACK + 0.1]);
    }

    fn corridor(&mut self, rooms: usize) {
        let (sign, paints) = (self.slot.side.sign(), self.paints);
        let end = site_end(rooms);
        let (width, x) = (end - LOBBY_EDGE, sign * (LOBBY_EDGE + end) / 2.0);
        self.block([width, 0.02, DEPTH], [x, 0.01, CENTER], &paints.oak);
        let carpet = self.accent.carpet.clone();
        let runner = [width - 0.6, 0.03, 1.6];
        self.block(runner, [x, 0.02, FRONT / 2.0], &carpet);
        self.block(
            [width - 1.0, 0.05, 0.14],
            [x, CEILING - 0.06, 2.0],
            &paints.lamp,
        );
        // Between the lobby and the first room.
        let wall = [WALL, CEILING, ROOM_FRONT - BACK];
        let at = [sign * LOBBY_EDGE, CEILING / 2.0, (ROOM_FRONT + BACK) / 2.0];
        self.block(wall, at, &paints.plaster);
    }

    fn room(&mut self, index: usize, name: &str) {
        let paints = self.paints;
        let sign = self.slot.side.sign();
        let [x, _, z] = middle(self.slot, Some(index));
        let deep = ROOM_FRONT - BACK;
        let (carpet, fabric, light, wall) = (
            self.accent.carpet.clone(),
            self.accent.fabric.clone(),
            self.accent.light.clone(),
            self.accent.wall.clone(),
        );
        self.block([ROOM_WIDTH - 0.3, 0.03, deep - 0.3], [x, 0.02, z], &carpet);
        // Towards the next room.
        let divider = [WALL, CEILING, deep];
        let edge = x + sign * ROOM_WIDTH / 2.0;
        self.block(divider, [edge, CEILING / 2.0, z], &paints.plaster);
        // Glass to either side of the door, and a beam above.
        let pane = (ROOM_WIDTH - DOOR_WIDTH) / 2.0;
        for side in [-1.0, 1.0] {
            let at = x + side * (DOOR_WIDTH + pane) / 2.0;
            self.block([pane, 2.9, 0.05], [at, 1.45, ROOM_FRONT], &paints.glass);
            let post = x + side * DOOR_WIDTH / 2.0;
            self.block([0.09, 2.9, 0.12], [post, 1.45, ROOM_FRONT], &paints.dark);
        }
        let beam = CEILING - 2.9;
        let at = [x, 2.9 + beam / 2.0, ROOM_FRONT];
        self.block([ROOM_WIDTH, beam, 0.14], at, &wall);
        self.block([DOOR_WIDTH, 0.04, 0.16], [x, 2.9, ROOM_FRONT], &light);

        self.cylinder(2.0 * TABLE_RADIUS, 0.07, [x, 0.7, z], &paints.walnut);
        self.cylinder(0.28, 0.7, [x, 0.0, z], &paints.dark);
        for stool in 0..6 {
            let (sin, cos) = ((stool as f32 + 0.5) * std::f32::consts::TAU / 6.0).sin_cos();
            let at = [x + 1.1 * sin, 0.0, z + 1.1 * cos];
            self.cylinder(0.38, 0.46, at, &fabric);
        }
        // A screen, and something different in each corner.
        self.block([2.9, 1.65, 0.06], [x, 1.9, BACK + 0.05], &paints.dark);
        self.block([2.7, 0.04, 0.02], [x, 1.18, BACK + 0.09], &light);
        let corner = ROOM_WIDTH / 2.0 - 0.7;
        let side = if index.is_multiple_of(2) { 1.0 } else { -1.0 };
        self.plant(x + side * corner, BACK + 0.65);
        for shelf in 0..4 {
            let at = [x - side * corner, 0.45 + shelf as f32 * 0.55, BACK + 0.25];
            self.block([1.0, 0.05, 0.4], at, &paints.walnut);
            for book in 0..5 {
                let height = 0.24 + 0.03 * ((book * 7 + shelf * 3 + index) % 4) as f32;
                let at = [
                    at[0] - 0.36 + book as f32 * 0.13,
                    at[1] + 0.03 + height / 2.0,
                    at[2],
                ];
                let paint = match (book + shelf + index) % 3 {
                    0 => &fabric,
                    1 => &paints.pot,
                    _ => &wall,
                };
                self.block([0.09, height, 0.26], at, paint);
            }
        }
        self.lamp(x, z, true);
        self.sign(
            &format!("# {name}"),
            0.42,
            TEXT,
            [x, 3.75, ROOM_FRONT + 0.1],
        );
    }
}

/// Whether other floors are in view now, or the tower is different.
fn view_changes(
    tower: Res<Tower>,
    player: Single<&Transform, With<Player>>,
    mut last: Local<Option<usize>>,
) -> bool {
    let here = tower::nearest_floor(player.translation.y);
    last.replace(here) != Some(here) || tower.is_changed()
}

/// Builds the floors in view, and takes the others down.
fn build_barriers(
    mut commands: Commands,
    tower: Res<Tower>,
    access: Res<Access>,
    old: Query<Entity, With<Barrier>>,
    shapes: Res<Shapes>,
    paints: Res<Paints>,
) {
    const THICKNESS: f32 = 0.3;
    for barrier in &old {
        commands.entity(barrier).despawn();
    }
    for (slot, site) in tower.layout.sites() {
        if access.problem(&tower, slot).is_none() {
            continue;
        }
        let sign = slot.side.sign();
        let end = site_end(site.rooms.len());
        let at = Transform::from_xyz(0.0, floor_height(slot.floor), 0.0);
        commands
            .spawn((Barrier, at, Visibility::default()))
            .with_children(|parent| {
                let mut block = |size: [f32; 3], x: f32, z: f32, paint| {
                    let at = [sign * x, CEILING / 2.0, z];
                    parent.spawn(part(&shapes.block, size, at, paint));
                };
                let edge = LIFT_EDGE + THICKNESS / 2.0;
                block([THICKNESS, CEILING, DEPTH], edge, CENTER, &paints.barrier);
                let front = [end - LIFT_EDGE, CEILING, 0.02];
                block(front, (LIFT_EDGE + end) / 2.0, FRONT + 0.05, &paints.tint);
                parent.spawn((
                    Label::sign("No entry", 0.6, RED),
                    Transform::from_xyz(sign * (LIFT_EDGE + LOBBY_EDGE) / 2.0, 1.2, FRONT),
                ));
            });
    }
}

fn build_floors(
    mut commands: Commands,
    tower: Res<Tower>,
    player: Single<&Transform, With<Player>>,
    built: Query<(Entity, &Floor)>,
    shapes: Res<Shapes>,
    paints: Res<Paints>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let here = tower::nearest_floor(player.translation.y);
    let mut standing = HashSet::new();
    for (entity, &Floor(floor)) in &built {
        if tower.is_changed() || floor.abs_diff(here) > FLOORS_IN_VIEW {
            commands.entity(entity).despawn();
        } else {
            standing.insert(floor);
        }
    }
    for (slot, site) in tower.layout.sites() {
        if slot.floor.abs_diff(here) > FLOORS_IN_VIEW || standing.contains(&slot.floor) {
            continue;
        }
        let accent = Accent::new(site, &mut materials);
        commands
            .spawn((
                Floor(slot.floor),
                Transform::from_xyz(0.0, floor_height(slot.floor), 0.0),
                Visibility::default(),
            ))
            .with_children(|parent| {
                let mut builder = Builder {
                    parent,
                    shapes: &shapes,
                    paints: &paints,
                    accent,
                    slot,
                };
                builder.shell(site_end(site.rooms.len()));
                builder.lobby(site);
                if !site.rooms.is_empty() {
                    builder.corridor(site.rooms.len());
                }
                for (index, room) in site.rooms.iter().enumerate() {
                    builder.room(index, room);
                }
            });
    }
}

fn build_lift(
    mut commands: Commands,
    tower: Res<Tower>,
    built: Query<Entity, With<LiftPart>>,
    shapes: Res<Shapes>,
    paints: Res<Paints>,
) {
    for entity in &built {
        commands.entity(entity).despawn();
    }
    if !tower.is_known() {
        return;
    }
    let top = floor_height(tower.layout.floors.len()) + 1.0;
    let shaft = (LiftPart, Transform::default(), Visibility::default());
    commands.spawn(shaft).with_children(|parent| {
        for side in Side::BOTH {
            for z in [BACK + 0.2, FRONT - 0.2] {
                let at = [side.sign() * (LIFT_EDGE - 0.12), top / 2.0 - 0.5, z];
                let post = [0.16, top + 1.0, 0.16];
                parent.spawn(part(&shapes.cylinder, post, at, &paints.dark));
            }
        }
    });
    let platform = (
        LiftPart,
        Platform,
        Transform::from_xyz(0.0, tower.height, 0.0),
        Visibility::default(),
    );
    commands.spawn(platform).with_children(|parent| {
        let width = 2.0 * LIFT_EDGE - 0.5;
        let depth = DEPTH - 0.2;
        let mut put = |size, at, paint| {
            parent.spawn(part(&shapes.block, size, at, paint));
        };
        put([width, 0.22, depth], [0.0, -0.1, CENTER], &paints.platform);
        put(
            [width - 1.2, 0.02, depth - 1.2],
            [0.0, 0.015, CENTER],
            &paints.oak,
        );
        for z in [BACK + 0.1, FRONT - 0.1] {
            put([width, 0.05, 0.05], [0.0, -0.1, z], &paints.rim);
            put([width, 0.9, 0.04], [0.0, 0.5, z], &paints.glass);
            put([width, 0.05, 0.07], [0.0, 0.97, z], &paints.dark);
        }
        for side in Side::BOTH {
            let x = side.sign() * width / 2.0;
            put([0.05, 0.05, depth], [x, -0.1, CENTER], &paints.rim);
        }
    });
}

/// The ground, the light from outside, and a city in the distance.
fn build_surroundings(
    mut commands: Commands,
    shapes: Res<Shapes>,
    paints: Res<Paints>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        DirectionalLight {
            color: Color::srgb(0.80, 0.87, 1.0),
            illuminance: 1_900.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(6.0, 9.0, 16.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let ground = materials.add(matte(Color::srgb(0.05, 0.06, 0.09)));
    // A plaza in front, with a path to the lift.
    let paving = materials.add(matte(Color::srgb(0.16, 0.18, 0.23)));
    let path = materials.add(matte(Color::srgb(0.27, 0.28, 0.32)));
    let mut put = |mesh: &Handle<Mesh>, size: [f32; 3], at: [f32; 3], paint: &Paint| {
        commands.spawn(part(mesh, size, at, paint));
    };
    put(
        &shapes.block,
        [600.0, 1.0, 240.0],
        [0.0, -1.0, -60.0],
        &ground,
    );
    put(
        &shapes.block,
        [160.0, 0.1, 40.0],
        [0.0, -0.5, 10.0],
        &paving,
    );
    put(&shapes.block, [6.0, 0.1, 40.0], [0.0, -0.44, 24.0], &path);
    for index in -5..=5 {
        let x = index as f32 * 12.0 + 6.0;
        put(&shapes.cylinder, [0.1, 0.8, 0.1], [x, 0.0, 6.5], &path);
        put(&shapes.ball, [0.3; 3], [x, 0.45, 6.5], &paints.lamp);
    }
    let house = materials.add(matte(Color::srgb(0.05, 0.065, 0.11)));
    let window = materials.add(glowing(Color::srgb(0.95, 0.75, 0.45), 0.8));
    for index in 0..70_u32 {
        // Scattered, but the same every time.
        let random = |salt: u32| (index.wrapping_mul(7919 + salt * 104_729) % 1009) as f32 / 1009.0;
        let height = 8.0 + 42.0 * random(1) * random(2);
        let width = 6.0 + 8.0 * random(3);
        let (x, z) = (random(4) * 300.0 - 150.0, -45.0 - 80.0 * random(5));
        let at = [x, height / 2.0 - 1.0, z];
        put(&shapes.block, [width, height, width], at, &house);
        for lit in 0..5 {
            let (dx, dy) = (random(6 + lit) - 0.5, random(20 + lit));
            let at = [x + dx * width * 0.8, dy * (height - 2.0), z + width / 2.0];
            put(&shapes.block, [0.5, 0.7, 0.05], at, &window);
        }
    }
}

fn move_platform(tower: Res<Tower>, mut platform: Query<&mut Transform, With<Platform>>) {
    for mut platform in &mut platform {
        if platform.translation.y != tower.height {
            platform.translation.y = tower.height;
        }
    }
}

/// Light costs more than what it falls on.
fn hide_distant_lamps(
    player: Single<&Transform, With<Player>>,
    mut lamps: Query<(&Lamp, &mut Visibility)>,
) {
    let here = tower::nearest_floor(player.translation.y);
    for (lamp, mut visibility) in &mut lamps {
        visibility.set_if_neq(if lamp.0.abs_diff(here) <= LAMPS_IN_VIEW {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}
