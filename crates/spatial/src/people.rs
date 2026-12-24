//! What people look like.

use bevy::prelude::*;

use crate::look::{GREEN, Shapes, glowing, matte, name_color, part};
use crate::world::{Person, Player};

/// How far people move before a step is complete.
const STRIDE: f32 = 1.1;
const TURN_RATE: f32 = 10.0;

pub fn plugin(app: &mut App) {
    app.init_resource::<Shared>()
        .add_systems(Update, (dress, show_speaking, animate));
}

/// Materials that everyone uses.
#[derive(Resource)]
struct Shared {
    eyes: Handle<StandardMaterial>,
    speaking: Handle<StandardMaterial>,
    own: Handle<StandardMaterial>,
    torso: Handle<Mesh>,
    ring: Handle<Mesh>,
}

impl FromWorld for Shared {
    fn from_world(world: &mut World) -> Self {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        let torso = meshes.add(Capsule3d::new(0.27, 0.5));
        let ring = meshes.add(Torus::new(0.42, 0.5));
        let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
        Self {
            eyes: materials.add(matte(Color::srgb(0.05, 0.05, 0.07))),
            speaking: materials.add(glowing(GREEN, 4.0)),
            own: materials.add(glowing(Color::srgb(0.8, 0.85, 1.0), 0.6)),
            torso,
            ring,
        }
    }
}

/// The parts of a person.
#[derive(Component)]
struct Figure {
    body: Entity,
    ring: Entity,
    was_at: Vec3,
    walked: f32,
    /// From 0 to 1, how much they are walking now.
    pace: f32,
}

fn dress(
    mut commands: Commands,
    // Names are unknown until logged in.
    people: Query<(Entity, &Person, &Transform), Without<Figure>>,
    shapes: Res<Shapes>,
    shared: Res<Shared>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (entity, person, at) in &people {
        if person.member.name.is_empty() {
            continue;
        }
        let color = name_color(&person.member.name);
        let clothes = materials.add(matte(color));
        let skin = materials.add(matte(color.mix(&Color::WHITE, 0.55)));
        let ball = |size, at, paint| part(&shapes.ball, [size; 3], at, paint);
        let body = (Transform::default(), Visibility::default());
        let body = commands.spawn(body).id();
        commands.entity(body).with_children(|body| {
            body.spawn((
                Mesh3d(shared.torso.clone()),
                MeshMaterial3d(clothes),
                Transform::from_xyz(0.0, 0.62, 0.0),
            ));
            body.spawn(ball(0.52, [0.0, 1.38, 0.0], &skin));
            for x in [-0.09, 0.09] {
                body.spawn(ball(0.07, [x, 1.42, 0.235], &shared.eyes));
            }
        });
        let ring = commands
            .spawn((
                Mesh3d(shared.ring.clone()),
                MeshMaterial3d(shared.own.clone()),
                Transform::from_xyz(0.0, 0.06, 0.0).with_scale(Vec3::new(1.0, 0.3, 1.0)),
                Visibility::Hidden,
            ))
            .id();
        commands.entity(entity).add_children(&[body, ring]);
        commands.entity(entity).insert(Figure {
            body,
            ring,
            was_at: at.translation,
            walked: 0.0,
            pace: 0.0,
        });
    }
}

fn show_speaking(
    people: Query<(Ref<Person>, Ref<Figure>, Option<&Player>)>,
    shared: Res<Shared>,
    mut rings: Query<(&mut Visibility, &mut MeshMaterial3d<StandardMaterial>)>,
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

/// People face where they walk, with a spring in their step.
fn animate(
    time: Res<Time>,
    mut people: Query<(&Transform, &mut Figure)>,
    mut bodies: Query<&mut Transform, Without<Figure>>,
) {
    let seconds = time.delta_secs().max(0.001);
    for (at, mut figure) in &mut people {
        let moved = (at.translation - figure.was_at).with_y(0.0);
        figure.was_at = at.translation;
        // Being moved elsewhere is not walking.
        let distance = moved.length().min(1.0);
        figure.walked += distance;
        let pace = (distance / seconds / 3.0).min(1.0);
        figure.pace += (pace - figure.pace) * (12.0 * seconds).min(1.0);
        let Ok(mut body) = bodies.get_mut(figure.body) else {
            continue;
        };
        if distance / seconds > 0.5 {
            let facing = Quat::from_rotation_y(moved.x.atan2(moved.z));
            let progress = (TURN_RATE * seconds).min(1.0);
            body.rotation = body.rotation.slerp(facing, progress);
        }
        let step = figure.walked / STRIDE * std::f32::consts::PI;
        body.translation.y = step.sin().abs() * 0.09 * figure.pace;
    }
}
