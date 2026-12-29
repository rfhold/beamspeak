//! Text that belongs to things in the tower: signs, names, and what people
//! say.

use beamspeak_core::Member;
use beamspeak_tower::{FLOOR_HEIGHT, FRONT, LIFT_EDGE};
use bevy::prelude::*;
use bevy::ui::UiSystems;

use crate::hud::show_dots;
use crate::look::{FAILED, Fonts, MUTED, PANEL, RAISED, SYSTEM, TEXT, name_color};
use crate::screens::Screens;
use crate::world::{Person, Player, in_earshot};

/// Text on screen keeps its shape, so signs change size only in steps.
const SIGN_STEP: f32 = 2.0;
const BUBBLE_WIDTH: f32 = 280.0;
/// Between bubbles and the edge of the window.
const MARGIN: f32 = 12.0;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (show_signs, show_names, show_lacks, show_remarks))
        .add_systems(
            PostUpdate,
            place
                .after(TransformSystems::Propagate)
                // It also sets the size of text.
                .before(UiSystems::Content),
        );
}

/// Writes something on the wall.
#[derive(Component)]
#[require(Visibility)]
pub struct Label {
    text: String,
    /// In meters.
    size: f32,
    color: Color,
}

impl Label {
    pub fn sign(text: &str, size: f32, color: Color) -> Self {
        Self {
            text: text.into(),
            size,
            color,
        }
    }
}

/// Names that would cover each other are stacked.
const NAME_SIZE: Vec2 = Vec2::new(74.0, 21.0);

/// What is over the head of someone who does not hear, or is not heard.
#[derive(Clone, Copy, PartialEq)]
enum Lack {
    /// Is not in voice.
    Voice,
    /// Has the microphone off.
    Microphone,
}

/// With the space below it.
const SIGN_HEIGHT: f32 = 40.0;

impl Lack {
    fn of(member: &Member) -> Option<Self> {
        match (member.in_voice, member.muted) {
            (false, _) => Some(Self::Voice),
            (true, true) => Some(Self::Microphone),
            (true, false) => None,
        }
    }

    /// A crossed out speaker, or a crossed out microphone, and how far apart
    /// its dots are.
    fn picture(self) -> (&'static [&'static str], f32) {
        match self {
            Self::Voice => (
                &[
                    "....#......",
                    "...##......",
                    "..###.#...#",
                    "#####..#.#.",
                    "#####...#..",
                    "#####..#.#.",
                    "..###.#...#",
                    "...##......",
                    "....#......",
                ],
                4.0,
            ),
            Self::Microphone => (
                &[
                    ".#....###......",
                    "..#..#####.....",
                    "...#.#####.....",
                    "....#.####.....",
                    ".....#.###.....",
                    "...#..#.##.#...",
                    "...#.#.#.#.#...",
                    "...#..#.#..#...",
                    "....#....#.....",
                    ".....####.#....",
                    ".......#...#...",
                    ".......#....#..",
                    ".....#####...#.",
                ],
                3.0,
            ),
        }
    }
}

/// The space it takes over a name.
fn sign_height(member: &Member) -> f32 {
    Lack::of(member).map_or(0.0, |_| SIGN_HEIGHT)
}

/// Follows something in the tower across the screen.
#[derive(Component)]
struct Follows {
    target: Entity,
    above: f32,
    /// The size of letters in meters, if they get smaller with distance.
    size: Option<f32>,
    /// Whether the edge of the window holds it back.
    stays_visible: bool,
}

#[derive(Component)]
struct NameOf(Entity);

/// A picture over the name of this person, for when it applies.
#[derive(Component)]
struct LackSign(Entity, Lack);

#[derive(Component)]
struct Bubble(Entity);

/// Centers its child on a point, and puts it above that.
fn anchor() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: px(0),
        height: px(0),
        justify_content: JustifyContent::Center,
        align_items: AlignItems::End,
        ..default()
    }
}

fn show_signs(
    mut commands: Commands,
    labels: Query<(Entity, &Label), Added<Label>>,
    fonts: Res<Fonts>,
) {
    for (entity, label) in &labels {
        commands.spawn((
            Follows {
                target: entity,
                above: 0.0,
                size: Some(label.size),
                stays_visible: false,
            },
            anchor(),
            Visibility::Hidden,
            ZIndex(-2),
            children![(
                Text::new(&label.text),
                fonts.sign(&label.text),
                TextColor(label.color),
                TextLayout::no_wrap(),
                Node {
                    flex_shrink: 0.0,
                    ..default()
                },
            )],
        ));
    }
}

fn show_names(
    mut commands: Commands,
    people: Query<(Entity, Ref<Person>, Has<Player>)>,
    names: Query<(Entity, &NameOf)>,
    mut texts: Query<&mut TextColor>,
    fonts: Res<Fonts>,
) {
    for (entity, person, own) in &people {
        let member = &person.member;
        if !person.is_changed() || member.name.is_empty() {
            continue;
        }
        let color = if member.speaking {
            SYSTEM
        } else if member.in_voice {
            name_color(&member.name)
        } else {
            MUTED
        };
        if let Some((name, _)) = names.iter().find(|(_, name)| name.0 == entity) {
            if let Ok(mut text) = texts.get_mut(name) {
                text.set_if_neq(TextColor(color));
            }
            continue;
        }
        let shown = if own { "You" } else { member.name.as_str() };
        let follows = Follows {
            target: entity,
            above: 1.75,
            size: None,
            stays_visible: false,
        };
        commands
            .spawn((follows, anchor(), Visibility::Hidden, ZIndex(-1)))
            .with_children(|anchor| {
                anchor
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(7), px(1)),
                            border_radius: BorderRadius::all(px(6)),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(PANEL.with_alpha(0.6)),
                    ))
                    .with_child((
                        NameOf(entity),
                        Text::new(shown),
                        fonts.bold(13.0),
                        TextColor(color),
                        TextLayout::no_wrap(),
                    ))
                    .with_children(|name| {
                        for lack in [Lack::Voice, Lack::Microphone] {
                            let (rows, pitch) = lack.picture();
                            let width = rows[0].len() as f32 * pitch;
                            let node = Node {
                                position_type: PositionType::Absolute,
                                left: percent(50),
                                bottom: percent(100),
                                width: px(width),
                                height: px(SIGN_HEIGHT),
                                margin: UiRect::left(px(-width / 2.0)),
                                ..default()
                            };
                            let lit = rows.iter().enumerate().flat_map(|(row, dots)| {
                                let columns = dots.match_indices('#');
                                columns.map(move |(column, _)| (row, column))
                            });
                            name.spawn((LackSign(entity, lack), node, Visibility::Hidden))
                                .with_children(|it| show_dots(it, pitch, FAILED, lit));
                        }
                    });
            });
    }
}

fn show_lacks(people: Query<&Person>, mut signs: Query<(&LackSign, &mut Visibility)>) {
    for (LackSign(person, lack), mut visibility) in &mut signs {
        let person = people.get(*person).ok();
        let applies = person.and_then(|it| Lack::of(&it.member)) == Some(*lack);
        visibility.set_if_neq(match applies {
            true => Visibility::Inherited,
            false => Visibility::Hidden,
        });
    }
}

/// Shows what people nearby just said in bubbles.
fn show_remarks(
    mut commands: Commands,
    player: Single<&Transform, With<Player>>,
    people: Query<(Entity, &Person, &Transform)>,
    bubbles: Query<(Entity, &Bubble, &Children)>,
    mut borders: Query<(&mut BorderColor, &Children)>,
    mut texts: Query<&mut Text>,
    fonts: Res<Fonts>,
) {
    for (bubble, Bubble(speaker), _) in &bubbles {
        let person = people.get(*speaker).ok();
        if person.is_none_or(|(_, person, _)| person.member.remark.is_none()) {
            commands.entity(bubble).despawn();
        }
    }
    for (entity, person, at) in &people {
        let Some(remark) = &person.member.remark else {
            continue;
        };
        let border = BorderColor::all(if remark.spoken { SYSTEM } else { RAISED });
        if let Some((_, _, parts)) = bubbles.iter().find(|(_, bubble, _)| bubble.0 == entity) {
            if let Ok((mut color, words)) = borders.get_mut(parts[0])
                && let Ok(mut text) = texts.get_mut(words[0])
            {
                color.set_if_neq(border);
                text.set_if_neq(Text::new(&remark.text));
            }
            continue;
        }
        if !in_earshot(&player, at) {
            continue;
        }
        let follows = Follows {
            target: entity,
            above: 2.3,
            size: None,
            stays_visible: true,
        };
        let below = sign_height(&person.member);
        commands
            .spawn((Bubble(entity), follows, anchor(), Visibility::Hidden))
            .with_children(|anchor| {
                anchor
                    .spawn((
                        Node {
                            max_width: px(BUBBLE_WIDTH),
                            margin: UiRect::bottom(px(below)),
                            padding: UiRect::axes(px(11), px(7)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(12)),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(PANEL),
                        border,
                    ))
                    .with_child((
                        Text::new(&remark.text),
                        fonts.regular(15.0),
                        TextColor(TEXT),
                    ));
            });
    }
}

/// Whether a floor or ceiling is in the way.
pub fn is_behind_floor(eye: Vec3, at: Vec3) -> bool {
    // There is none around the lift.
    if at.x.abs() < LIFT_EDGE {
        return false;
    }
    let enters = eye.lerp(at, (eye.z - FRONT) / (eye.z - at.z));
    let floor = |height: f32| (height / FLOOR_HEIGHT).floor();
    floor(enters.y) != floor(at.y)
}

fn place(
    mut commands: Commands,
    camera: Single<(&Camera, &GlobalTransform)>,
    targets: Query<(&GlobalTransform, &InheritedVisibility)>,
    mut labels: Query<(
        Entity,
        &Follows,
        &mut UiTransform,
        &mut Visibility,
        &Children,
    )>,
    mut fonts: Query<&mut TextFont>,
    people: Query<&Person>,
    screens: Query<&Screens>,
) {
    // Each with the height of what is there.
    let mut names: Vec<(Vec2, f32)> = Vec::new();
    let (camera, eye) = *camera;
    let Some(window) = camera.logical_viewport_size() else {
        return;
    };
    for (label, follows, mut position, mut visibility, children) in &mut labels {
        let Ok((target, seen)) = targets.get(follows.target) else {
            commands.entity(label).despawn();
            continue;
        };
        let above = screens
            .get(follows.target)
            .map_or(Vec2::ZERO, |it| it.above);
        let at = target.translation() + Vec3::Y * follows.above + above.extend(0.0);
        let mut place = camera.world_to_viewport(eye, at).ok();
        if !follows.stays_visible && is_behind_floor(eye.translation(), at) {
            place = None;
        }
        if follows.stays_visible {
            place = place.map(|place| {
                let side = BUBBLE_WIDTH / 2.0 + MARGIN;
                let x = place.x.clamp(side, (window.x - side).max(side));
                Vec2::new(x, place.y.clamp(90.0, window.y - MARGIN))
            });
        }
        let Some(mut place) = place.filter(|_| seen.get()) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        if let Some(size) = follows.size {
            let higher = camera.world_to_viewport(eye, at + Vec3::Y * size);
            let pixels = higher.map_or(0.0, |higher| place.y - higher.y);
            let pixels = (pixels / SIGN_STEP).round() * SIGN_STEP;
            // Beyond this they are illegible, or fill the window.
            if !(8.0..=120.0).contains(&pixels) {
                visibility.set_if_neq(Visibility::Hidden);
                continue;
            }
            for child in children {
                if let Ok(mut font) = fonts.get_mut(*child)
                    && font.font_size != pixels.into()
                {
                    font.font_size = pixels.into();
                }
            }
        }
        if follows.size.is_none() && !follows.stays_visible {
            let person = people.get(follows.target);
            let height = NAME_SIZE.y + person.map_or(0.0, |it| sign_height(&it.member));
            let covers = |(other, its_height): &(Vec2, f32), place: Vec2| {
                (other.x - place.x).abs() < NAME_SIZE.x
                    && place.y - height < other.y
                    && other.y - its_height < place.y
            };
            while let Some((other, its_height)) = names.iter().find(|it| covers(it, place)) {
                place.y = other.y - its_height - 1.0;
            }
            names.push((place, height));
        }
        visibility.set_if_neq(Visibility::Inherited);
        // Unlike a change to the node, this needs no new layout. Whole pixels
        // keep text sharp.
        let place = Val2::px(place.x.round(), place.y.round());
        position.set_if_neq(UiTransform::from_translation(place));
    }
}
