//! Walking and looking on devices without a keyboard and mouse.

use bevy::input::touch::Touches;
use bevy::prelude::*;

use crate::camera::Zoom;
use crate::look::{MUTED, PANEL, RAISED};
use crate::phone::Phone;
use crate::screens::Viewing;

const RADIUS: f32 = 60.0;
const KNOB: f32 = 26.0;
const LEFT: f32 = 20.0;
/// How far beyond the stick a thumb may land.
const SLACK: f32 = 25.0;
/// Pushing further than this, in radii, is running.
const RUN: f32 = 1.4;

/// Whether the user has only their fingers.
#[derive(Resource, Default)]
pub struct TouchScreen(pub bool);

/// A thumbstick in the corner.
#[derive(Resource, Default)]
pub struct Stick {
    finger: Option<u64>,
    /// From the middle, in radii, with Y pointing down.
    push: Vec2,
}

impl Stick {
    /// Where to walk, as X and Z. Slower for less than a full push.
    pub fn direction(&self) -> Vec2 {
        self.push.clamp_length_max(1.0)
    }

    pub fn is_running(&self) -> bool {
        self.push.length() > RUN
    }
}

#[derive(Component)]
struct Base;
#[derive(Component)]
struct Knob;

pub fn plugin(app: &mut App) {
    app.init_resource::<Stick>();
    if app.world().resource::<TouchScreen>().0 {
        app.add_systems(Startup, build)
            .add_systems(PreUpdate, push.after(bevy::input::InputSystems))
            .add_systems(Update, (show, pinch));
    }
}

/// Above the buttons, which take more rows on narrow screens.
fn bottom(window: &Window) -> f32 {
    if window.width() < window.height() {
        190.0
    } else {
        84.0
    }
}

fn build(mut commands: Commands) {
    let base = Node {
        position_type: PositionType::Absolute,
        left: px(LEFT),
        width: px(2.0 * RADIUS),
        height: px(2.0 * RADIUS),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::MAX,
        ..default()
    };
    let knob = Node {
        position_type: PositionType::Absolute,
        width: px(2.0 * KNOB),
        height: px(2.0 * KNOB),
        border_radius: BorderRadius::MAX,
        ..default()
    };
    commands
        .spawn((Base, base, BackgroundColor(PANEL), BorderColor::all(RAISED)))
        .with_child((Knob, knob, BackgroundColor(MUTED), Pickable::IGNORE));
}

fn push(
    touches: Res<Touches>,
    panels: Res<crate::panels::Panels>,
    window: Single<&Window>,
    phone: Res<Phone>,
    viewing: Res<Viewing>,
    mut stick: ResMut<Stick>,
) {
    if panels.open() {
        *stick = Stick::default();
        return;
    }
    let middle = Vec2::new(LEFT + RADIUS, window.height() - bottom(&window) - RADIUS);
    let landed = touches
        .iter_just_pressed()
        // The phone or a picture covers it.
        .filter(|_| !(phone.is_out() && window.width() < window.height()))
        .filter(|_| !viewing.is_filled())
        .find(|touch| touch.start_position().distance(middle) < RADIUS + SLACK);
    if let (None, Some(touch)) = (stick.finger, landed) {
        stick.finger = Some(touch.id());
    }
    let touch = stick.finger.and_then(|id| touches.get_pressed(id));
    if let Some(touch) = touch {
        stick.push = (touch.position() - middle) / RADIUS;
    } else if stick.finger.is_some() {
        *stick = Stick::default();
    }
}

fn show(
    stick: Res<Stick>,
    window: Single<&Window>,
    mut base: Single<&mut Node, (With<Base>, Without<Knob>)>,
    mut knob: Single<&mut Node, With<Knob>>,
) {
    let place = px(bottom(&window));
    if base.bottom != place {
        base.bottom = place;
    }
    let at = Vec2::splat(RADIUS - KNOB) + stick.direction() * (RADIUS - KNOB);
    // The border counts.
    let (left, top) = (px(at.x - 1.0), px(at.y - 1.0));
    if (knob.left, knob.top) != (left, top) {
        (knob.left, knob.top) = (left, top);
    }
}

/// Two fingers away from the stick change the distance.
fn pinch(
    touches: Res<Touches>,
    stick: Res<Stick>,
    mut zoom: ResMut<Zoom>,
    panels: Res<crate::panels::Panels>,
) {
    if panels.open() {
        return;
    }
    let mut fingers = touches
        .iter()
        .filter(|touch| Some(touch.id()) != stick.finger);
    let (Some(a), Some(b), None) = (fingers.next(), fingers.next(), fingers.next()) else {
        return;
    };
    let before = a.previous_position().distance(b.previous_position());
    let now = a.position().distance(b.position());
    if before > 1.0 && now > 1.0 && before != now {
        zoom.scale(before / now);
    }
}
