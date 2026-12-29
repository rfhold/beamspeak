//! What people look like.

use std::f32::consts::{FRAC_PI_2, TAU};

use beamspeak_core::{NAME_DOTS, name_dots, voice_level};
use bevy::prelude::*;

use crate::look::{Dotted, LINE, PLATE, Paint, SYSTEM, YOU, glowing, matte, name_color, part};
use crate::phone::Phone;
use crate::screens::Screens;
use crate::world::{Person, Player};

/// How far people move before a step is complete.
const STRIDE: f32 = 1.1;
const TURN_RATE: f32 = 10.0;
/// How high the neck is.
const NECK: f32 = 1.06;

pub fn plugin(app: &mut App) {
    app.init_resource::<Shared>()
        .add_systems(Update, (dress, show_speaking, show_heads, animate, pulse));
}

/// How wide a face is, and the space between its dots.
const FACE: f32 = 0.6;
const DOT: f32 = 0.52 / NAME_DOTS as f32;

/// What everyone uses.
#[derive(Resource)]
struct Shared {
    torso: Handle<Mesh>,
    head: Handle<Mesh>,
    /// The dots of a face that are not lit.
    grid: Handle<Mesh>,
    ring: Handle<Mesh>,
    device: Handle<Mesh>,
    screen: Handle<Mesh>,
    unlit: Handle<Paint>,
    speaking: Handle<Paint>,
    own: Handle<Paint>,
}

impl FromWorld for Shared {
    fn from_world(world: &mut World) -> Self {
        const RING_DOTS: usize = 18;
        let around = (0..RING_DOTS).map(|index| {
            let (sin, cos) = (index as f32 / RING_DOTS as f32 * TAU).sin_cos();
            Vec3::new(sin * 0.55, 0.0, cos * 0.55)
        });
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        let torso = meshes.add(Capsule3d::new(0.25, 0.42));
        let head = meshes.add(rounded_slab(FACE, 0.13, 0.16));
        let grid = meshes.add(balls(0.016, face(|_, _| true)));
        let ring = meshes.add(balls(0.045, around));
        let device = meshes.add(Cuboid::new(0.24, 0.4, 0.035));
        let screen = meshes.add(Cuboid::new(0.24, 0.4, 0.025));
        let mut materials = world.resource_mut::<Assets<Paint>>();
        Self {
            torso,
            head,
            grid,
            ring,
            device,
            screen,
            unlit: materials.add(glowing(LINE, 0.5)),
            speaking: materials.add(glowing(SYSTEM, 3.0)),
            own: materials.add(glowing(YOU, 1.2)),
        }
    }
}

/// Where the dots of a face are that `is_lit` picks by row and column.
fn face(is_lit: impl Fn(usize, usize) -> bool) -> impl Iterator<Item = Vec3> {
    let cells = (0..NAME_DOTS * NAME_DOTS).map(|cell| (cell / NAME_DOTS, cell % NAME_DOTS));
    let middle = (NAME_DOTS - 1) as f32 / 2.0;
    cells
        .filter(move |&(row, column)| is_lit(row, column))
        .map(move |(row, column)| Vec3::new(column as f32 - middle, middle - row as f32, 0.0) * DOT)
}

/// Many balls that are drawn at once.
fn balls(radius: f32, places: impl Iterator<Item = Vec3>) -> Mesh {
    let ball = Sphere::new(radius).mesh().uv(12, 8);
    merged(places.map(|at| ball.clone().translated_by(at)))
}

/// Upright, facing forward.
fn rounded_slab(width: f32, corner: f32, depth: f32) -> Mesh {
    let inner = width - 2.0 * corner;
    let bars = [(width, inner), (inner, width)]
        .map(|(width, height)| Cuboid::new(width, height, depth).mesh().build());
    let post = Cylinder::new(corner, depth).mesh().resolution(24).build();
    let post = post.rotated_by(Quat::from_rotation_x(FRAC_PI_2));
    let corners = [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)]
        .map(|(x, y)| Vec3::new(x, y, 0.0) * inner / 2.0)
        .map(|at| post.clone().translated_by(at));
    merged(bars.into_iter().chain(corners))
}

fn merged(meshes: impl Iterator<Item = Mesh>) -> Mesh {
    let whole = meshes.reduce(|mut whole, mesh| {
        whole.merge(&mesh).expect("meshes of the same kind");
        whole
    });
    whole.expect("at least one mesh")
}

/// The parts of a person.
#[derive(Component)]
struct Figure {
    body: Entity,
    head: Entity,
    /// Their face, on the chest of those without a head.
    badge: Entity,
    /// The phone in their hands.
    device: Entity,
    ring: Entity,
    facing: Quat,
    /// From 0 to 1, how much they are bent over the phone.
    hunch: f32,
    was_at: Vec3,
    walked: f32,
    /// From 0 to 1, how much they are walking now.
    pace: f32,
}

fn dress(
    mut commands: Commands,
    // Names are unknown until logged in.
    people: Query<(Entity, &Person, &Transform), Without<Figure>>,
    shared: Res<Shared>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<Paint>>,
) {
    for (entity, person, at) in &people {
        if person.member.name.is_empty() {
            continue;
        }
        let name = &person.member.name;
        let color = name_color(name);
        let skin = materials.add(matte(PLATE).rim(color, 0.9));
        let lit = materials.add(glowing(color, 1.6));
        let dots = name_dots(name);
        let dots = meshes.add(balls(0.043, face(|row, column| dots[row][column])));
        let piece = |mesh: &Handle<Mesh>, paint: &Handle<Paint>, height, forward| {
            part(mesh, [1.0; 3], [0.0, height, forward], paint)
        };
        let body = (Transform::default(), Visibility::default());
        let body = commands.spawn(body).id();
        commands.entity(body).with_children(|body| {
            body.spawn(piece(&shared.torso, &skin, 0.54, 0.0));
        });
        let neck = (Transform::from_xyz(0.0, NECK, 0.0), Visibility::default());
        let head = commands.spawn(neck).id();
        commands.entity(head).with_children(|head| {
            let middle = 1.38 - NECK;
            head.spawn(piece(&shared.head, &skin, middle, 0.0));
            head.spawn(piece(&shared.grid, &shared.unlit, middle, 0.08));
            head.spawn(piece(&dots, &lit, middle, 0.08));
        });
        let chest = Transform::from_xyz(0.0, 0.72, 0.26).with_scale(Vec3::splat(0.45));
        let badge = commands.spawn((chest, Visibility::Hidden)).id();
        commands.entity(badge).with_children(|badge| {
            badge.spawn(piece(&dots, &lit, 0.0, 0.0));
        });
        // Below their eyes, with its screen toward them and its back to others.
        let held = Transform::from_xyz(0.0, 0.12, 0.44).with_rotation(Quat::from_rotation_x(0.25));
        let device = commands.spawn((held, Visibility::Hidden)).id();
        commands.entity(device).with_children(|device| {
            device.spawn(piece(&shared.device, &skin, 0.0, 0.0));
            device.spawn(piece(&shared.screen, &shared.own, 0.0, -0.03));
        });
        commands.entity(head).add_child(device);
        commands.entity(body).add_children(&[head, badge]);
        let ring = commands
            .spawn((
                Mesh3d(shared.ring.clone()),
                MeshMaterial3d(shared.own.clone()),
                Transform::from_xyz(0.0, 0.06, 0.0),
                Visibility::Hidden,
            ))
            .id();
        commands.entity(entity).add_children(&[body, ring]);
        commands.entity(entity).insert(Figure {
            body,
            head,
            badge,
            device,
            ring,
            facing: Quat::IDENTITY,
            hunch: 0.0,
            was_at: at.translation,
            walked: 0.0,
            pace: 0.0,
        });
    }
}

fn show_speaking(
    people: Query<(Ref<Person>, Ref<Figure>, Option<&Player>)>,
    shared: Res<Shared>,
    mut rings: Query<(&mut Visibility, &mut MeshMaterial3d<Paint>)>,
) {
    for (person, figure, player) in &people {
        if !person.is_changed() && !figure.is_added() {
            continue;
        }
        let Ok((mut visibility, mut paint)) = rings.get_mut(figure.ring) else {
            continue;
        };
        let speaking = person.member.speaking;
        *visibility = if speaking || player.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        paint.0 = if speaking {
            shared.speaking.clone()
        } else {
            shared.own.clone()
        };
    }
}

/// Those who share something have a screen instead.
fn show_heads(
    people: Query<(&Figure, Has<Screens>)>,
    mut parts: Query<&mut Visibility, Without<Figure>>,
) {
    for (figure, has_screen) in &people {
        let hidden = if has_screen {
            figure.head
        } else {
            figure.badge
        };
        for part in [figure.head, figure.badge] {
            if let Ok(mut visibility) = parts.get_mut(part) {
                visibility.set_if_neq(match part == hidden {
                    true => Visibility::Hidden,
                    false => Visibility::Inherited,
                });
            }
        }
    }
}

/// People turn to where they walk, with a spring in their step.
fn animate(
    time: Res<Time>,
    phone: Res<Phone>,
    mut people: Query<(&Transform, &mut Figure, &Person, Option<&Player>)>,
    mut bodies: Query<&mut Transform, Without<Figure>>,
    mut devices: Query<&mut Visibility>,
) {
    let seconds = time.delta_secs().max(0.001);
    for (at, mut figure, person, player) in &mut people {
        let moved = (at.translation - figure.was_at).with_y(0.0);
        figure.was_at = at.translation;
        // Being moved elsewhere is not walking.
        let distance = moved.length().min(1.0);
        figure.walked += distance;
        let pace = (distance / seconds / 3.0).min(1.0);
        figure.pace += (pace - figure.pace) * (12.0 * seconds).min(1.0);
        let on_phone = person.member.on_phone || player.is_some() && phone.is_out();
        let hunch = if on_phone { 1.0 } else { 0.0 };
        figure.hunch += (hunch - figure.hunch) * (9.0 * seconds).min(1.0);
        if let Ok(mut device) = devices.get_mut(figure.device) {
            device.set_if_neq(match on_phone {
                true => Visibility::Inherited,
                false => Visibility::Hidden,
            });
        }
        if let Ok(mut head) = bodies.get_mut(figure.head) {
            let bent = Quat::from_rotation_x(0.45 * figure.hunch);
            head.set_if_neq(head.with_rotation(bent));
        }
        let Ok(mut body) = bodies.get_mut(figure.body) else {
            continue;
        };
        if distance / seconds > 0.5 {
            // Never so far that nobody can tell who they are.
            let facing = Quat::from_rotation_y(moved.normalize().x * 0.75);
            let progress = (TURN_RATE * seconds).min(1.0);
            figure.facing = figure.facing.slerp(facing, progress);
        }
        // Partly to the side, where the phone and the bend can be seen.
        let aside = Quat::from_rotation_y(0.9);
        let facing = figure
            .facing
            .slerp(aside, figure.hunch * (1.0 - figure.pace));
        body.rotation = facing * Quat::from_rotation_x(0.28 * figure.hunch);
        let step = figure.walked / STRIDE * std::f32::consts::PI;
        body.translation.y = step.sin().abs() * 0.09 * figure.pace;
    }
}

/// Rings move with the voice.
fn pulse(
    time: Res<Time>,
    people: Query<(&Person, &Figure)>,
    mut rings: Query<&mut Transform, Without<Figure>>,
) {
    for (person, figure) in &people {
        let Ok(mut ring) = rings.get_mut(figure.ring) else {
            continue;
        };
        let size = if person.member.speaking {
            0.85 + 0.4 * voice_level(0, time.elapsed_secs_wrapped())
        } else {
            1.0
        };
        ring.set_if_neq(ring.with_scale(Vec3::new(size, 1.0, size)));
    }
}
