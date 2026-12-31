//! Looks at the user from the open side of the tower.

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;

use crate::world::Player;

const NEAREST: f32 = 9.0;
const FURTHEST: f32 = 70.0;
/// How far the camera is raised, per meter of distance.
const TILT: f32 = 0.17;
const FOLLOW_RATE: f32 = 7.0;

/// The distance to look from.
#[derive(Resource)]
pub struct Zoom(pub f32);

impl Zoom {
    pub fn scale(&mut self, factor: f32) {
        self.0 = (self.0 * factor).clamp(NEAREST, FURTHEST);
    }
}

pub fn plugin(app: &mut App) {
    if !app.world().contains_resource::<Zoom>() {
        app.insert_resource(Zoom(19.0));
    }
    app.add_systems(Startup, set_up).add_systems(
        PostUpdate,
        (zoom, follow).chain().before(TransformSystems::Propagate),
    );
}

fn set_up(mut commands: Commands, camera: Single<Entity, With<Camera3d>>) {
    let lens = PerspectiveProjection {
        fov: 42_f32.to_radians(),
        ..default()
    };
    commands
        .entity(*camera)
        .insert((Projection::Perspective(lens), Bloom::NATURAL));
}

fn zoom(
    mut wheel: MessageReader<MouseWheel>,
    mut zoom: ResMut<Zoom>,
    panels: Res<crate::panels::Panels>,
) {
    if panels.open() {
        wheel.clear();
        return;
    }
    for event in wheel.read() {
        let lines = match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y / 50.0,
        };
        zoom.scale((-0.12 * lines).exp());
    }
}

fn follow(
    time: Res<Time>,
    zoom: Res<Zoom>,
    player: Single<&Transform, (With<Player>, Without<Camera3d>)>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
    mut started: Local<bool>,
) {
    let focus = player.translation.with_z(0.0) + Vec3::Y * 2.6;
    let place = focus + Vec3::new(0.0, zoom.0 * TILT, zoom.0);
    let progress = if std::mem::replace(&mut *started, true) {
        1.0 - (-FOLLOW_RATE * time.delta_secs()).exp()
    } else {
        1.0
    };
    camera.translation = camera.translation.lerp(place, progress);
    camera.rotation = Transform::default()
        .looking_to(Vec3::new(0.0, -TILT, -1.0), Vec3::Y)
        .rotation;
}
