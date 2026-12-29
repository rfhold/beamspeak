//! What people show each other: whoever shares something has a screen instead
//! of a head.

use std::collections::{BTreeSet, HashMap};
use std::pin::Pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use beamspeak_core::ShareSize;
use beamspeak_tower::{Area, HEARING, LIFT_EDGE, LOBBY_EDGE, ROOM_WIDTH};
use beamspeak_voice::proximity::Pose;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use bevy::ui::UiSystems;

use crate::films::{self, Films};
use crate::hud::{Action, action_text, button};
use crate::labels::is_behind_floor;
use crate::look::{Dotted, Fonts, MUTED, PANEL, PLATE, Paint, Shapes, TEXT, YOU};
use crate::look::{matte, name_color, part};
use crate::touch::TouchScreen;
use crate::world::{Client, Known, Person, Player, in_earshot};

#[cfg(target_arch = "wasm32")]
use beamspeak_browser::Capture;
#[cfg(not(target_arch = "wasm32"))]
use beamspeak_native::Capture;

/// The most room for one screen, in meters, and for each of two.
const ROOM: Vec2 = Vec2::new(2.4, 1.7);
const ROOM_OF_TWO: Vec2 = Vec2::new(1.65, 1.2);
/// The shape of whatever has no picture yet.
const USUAL_SHAPE: Vec2 = Vec2::new(16.0, 9.0);
/// Just above the shoulders.
const BOTTOM: f32 = 1.14;
const FRAME: f32 = 0.04;
const GAP: f32 = 0.12;
/// How high the top of a head is.
const HEAD: f32 = 1.68;
/// How quickly a screen moves away from a wall.
const SLIDE_RATE: f32 = 6.0;
/// How much closer someone else has to be to become the large one, in meters.
const LEAD: f32 = 1.0;
/// Between requests for other sizes, so that the last one can arrive.
const PATIENCE: Duration = Duration::from_millis(250);
/// The least width of a screen that has words on it, in logical pixels.
const ROOM_FOR_WORDS: f32 = 90.0;
/// How long a problem is shown, in seconds.
const TROUBLE: f32 = 8.0;

/// Something that is shared, by [`beamspeak_core::Share::number`], or by the
/// user, by [`beamspeak_core::Share::place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Other(u32),
    Own(usize),
}

type Choice = Pin<Box<dyn Future<Output = Result<Option<Capture>, String>>>>;

/// While the user chooses what to share, and where they were in voice then.
#[derive(Default)]
pub struct Choosing(Option<(Choice, VoicePlace)>);

type VoicePlace = Option<(String, String)>;

impl Choosing {
    /// Systems ask only once at a time.
    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    pub fn screen(&mut self, client: &Client) {
        self.begin(Box::pin(films::choose_screen()), client);
    }

    pub fn camera(&mut self, client: &Client) {
        self.begin(Box::pin(films::choose_camera()), client);
    }

    fn begin(&mut self, choice: Choice, client: &Client) {
        self.0 = Some((choice, client.0.voice.borrow().voice_place()));
    }
}

/// What the user wants to see.
#[derive(Resource, Default)]
pub struct Viewing {
    wanted: BTreeSet<u32>,
    /// Those of them that are in earshot.
    near: BTreeSet<u32>,
    /// What fills the window.
    filled: Option<u32>,
    /// Whichever is watched in full size.
    large: Option<u32>,
    /// Watch everything without being asked.
    everything: bool,
    /// Why nothing is shared, and until when to say so.
    problem: Option<(String, f32)>,
}

impl Viewing {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(everything: bool) -> Self {
        Self {
            everything,
            ..default()
        }
    }

    /// Watches it, or fills the window with it if that is so already.
    pub fn look(&mut self, number: u32) {
        if !self.wanted.insert(number) {
            self.filled = Some(number);
        }
    }

    pub fn is_filled(&self) -> bool {
        self.filled.is_some()
    }

    pub fn shrink(&mut self) {
        self.filled = None;
    }

    /// Stops watching what fills the window.
    pub fn leave(&mut self) {
        if let Some(number) = self.filled.take() {
            self.wanted.remove(&number);
        }
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_ref().map(|(why, _)| why.as_str())
    }
}

pub fn plugin(app: &mut App) {
    films::plugin(app);
    app.init_resource::<Viewing>()
        .init_resource::<Kit>()
        .insert_non_send(Films::default())
        .insert_non_send(Choosing::default())
        .add_systems(Startup, build)
        .add_systems(
            Update,
            (
                choose,
                forget,
                ask.run_if(on_timer(PATIENCE)),
                roll,
                set_up,
                slide,
                (label_covers, fill, preview),
            )
                .chain()
                .after(crate::world::update_people),
        )
        .add_systems(
            PostUpdate,
            cover
                .after(TransformSystems::Propagate)
                .before(UiSystems::Content),
        );
}

/// What every screen uses.
#[derive(Resource)]
struct Kit {
    pane: Handle<Mesh>,
    dark: Handle<StandardMaterial>,
    stem: Handle<Paint>,
}

impl FromWorld for Kit {
    fn from_world(world: &mut World) -> Self {
        let pane = world
            .resource_mut::<Assets<Mesh>>()
            .add(Rectangle::new(1.0, 1.0));
        let dark = StandardMaterial {
            base_color: Color::srgb(0.02, 0.02, 0.026),
            unlit: true,
            ..default()
        };
        Self {
            pane,
            dark: world.resource_mut::<Assets<StandardMaterial>>().add(dark),
            stem: world.resource_mut::<Assets<Paint>>().add(matte(PLATE)),
        }
    }
}

/// Goes on with the choice that the system or browser offers.
fn choose(
    client: NonSend<Client>,
    mut choosing: NonSendMut<Choosing>,
    mut viewing: ResMut<Viewing>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs();
    if viewing.problem.as_ref().is_some_and(|(_, end)| *end < now) {
        viewing.problem = None;
    }
    let Some((choice, place)) = &mut choosing.0 else {
        return;
    };
    // This looks every frame, so nobody has to be woken.
    let Poll::Ready(chosen) = choice
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        return;
    };
    // Those who are there now may be others.
    let is_elsewhere = client.0.voice.borrow().voice_place() != *place;
    choosing.0 = None;
    match chosen {
        Ok(Some(_)) if is_elsewhere => {
            let why = "Nothing is shared, as you went elsewhere.";
            viewing.problem = Some((why.into(), now + TROUBLE));
        }
        Ok(Some(capture)) => client.0.remote().share(capture),
        Ok(None) => {}
        Err(why) => {
            viewing.problem = Some((format!("Nothing is shared. {why}"), now + TROUBLE));
        }
    }
}

/// Whoever stops sharing has to be asked for again.
fn forget(client: NonSend<Client>, mut viewing: ResMut<Viewing>) {
    let voice = client.0.voice.borrow();
    let shown = voice.shown().filter(|_| voice.in_voice);
    let shown: BTreeSet<u32> = shown.map(|(share, _)| share.number).collect();
    let viewing = viewing.bypass_change_detection();
    if viewing.everything {
        viewing.wanted.clone_from(&shown);
    }
    viewing.wanted.retain(|it| shown.contains(it));
    viewing.filled.take_if(|it| !shown.contains(it));
}

/// Watches the nearest in full size, others in earshot in the small one, and
/// those further away not at all until they are near again.
fn ask(
    client: NonSend<Client>,
    known: Res<Known>,
    player: Single<&Transform, With<Player>>,
    people: Query<&Transform, With<Person>>,
    mut viewing: ResMut<Viewing>,
) {
    let voice = client.0.voice.borrow();
    if !voice.in_voice {
        return;
    }
    let near = voice.shown().filter_map(|(share, _)| {
        let at = people.get(known.mate(&share.sharer)?).ok()?;
        let is_near = viewing.wanted.contains(&share.number) && in_earshot(&player, at);
        is_near.then(|| (share.number, at.translation.distance(player.translation)))
    });
    let near: HashMap<u32, f32> = near.collect();
    let effort = |(number, distance): &(&u32, &f32)| {
        let lead = if viewing.large == Some(**number) {
            LEAD
        } else {
            0.0
        };
        **distance - lead
    };
    let nearest = near
        .iter()
        .min_by(|a, b| effort(a).total_cmp(&effort(b)))
        .map(|(number, _)| *number);
    let large = viewing.filled.or(nearest);
    let changes = voice.shown().filter_map(|(share, _)| {
        let size = match share.number {
            number if large == Some(number) => Some(ShareSize::Full),
            number if near.contains_key(&number) => Some(ShareSize::Small),
            _ => None,
        };
        (size != share.watching).then_some((share.number, size))
    });
    let changes: Vec<_> = changes.collect();
    drop(voice);
    viewing.large = large;
    viewing.near = near.into_keys().collect();
    if !changes.is_empty() {
        client.0.update(move |client| {
            for (number, size) in changes {
                client.watch(number, size);
            }
        });
    }
}

fn roll(
    mut client: NonSendMut<Client>,
    mut films: NonSendMut<Films>,
    known: Res<Known>,
    player: Single<&Transform, With<Player>>,
    people: Query<&Transform, With<Person>>,
    mut images: ResMut<Assets<Image>>,
) {
    let mut shared = HashMap::new();
    {
        let voice = client.0.voice.borrow();
        for (share, _) in voice.shown().filter(|_| voice.in_voice) {
            let at = known.mate(&share.sharer).and_then(|it| people.get(it).ok());
            let volume = at.map_or(0.0, |at| {
                let ears = Pose::at(player.translation.to_array());
                let gains = HEARING.gains(&ears, at.translation.to_array());
                gains.left.max(gains.right)
            });
            // The small size has no sound.
            let is_full = share.watching == Some(ShareSize::Full);
            let volume = if is_full { volume } else { 0.0 };
            shared.insert(Source::Other(share.number), volume);
        }
        let own = voice.sharing().filter_map(|share| share.place);
        shared.extend(own.map(|place| (Source::Own(place), 0.0)));
    }
    films.roll(&mut client.0, &shared, &mut images);
}

type Picture = Option<(Handle<Image>, UVec2)>;

/// What someone has instead of a head.
#[derive(Component)]
pub struct Screens {
    /// Holds all of them.
    stand: Entity,
    shown: Vec<(u32, Picture)>,
    /// Where its top is, from that of a head.
    pub above: Vec2,
    width: f32,
}

/// Covers a screen, to be clicked.
#[derive(Component)]
struct Cover {
    pane: Entity,
    number: u32,
}

/// The largest size of this shape that fits.
fn fitting(shape: Vec2, room: Vec2) -> Vec2 {
    shape * (room / shape).min_element()
}

#[allow(clippy::too_many_arguments, reason = "it makes things of many kinds")]
fn set_up(
    mut commands: Commands,
    client: NonSend<Client>,
    films: NonSend<Films>,
    viewing: Res<Viewing>,
    known: Res<Known>,
    people: Query<(Entity, &Person, Option<&Screens>)>,
    kit: Res<Kit>,
    shapes: Res<Shapes>,
    mut paints: ResMut<Assets<Paint>>,
    mut pictures: ResMut<Assets<StandardMaterial>>,
) {
    let mut wanted: HashMap<Entity, Vec<(u32, Picture)>> = HashMap::new();
    let voice = client.0.voice.borrow();
    for (share, _) in voice.shown().filter(|_| voice.in_voice) {
        if let Some(person) = known.mate(&share.sharer) {
            let picture = films.of(Source::Other(share.number));
            let picture = picture.filter(|_| viewing.wanted.contains(&share.number));
            let shown = wanted.entry(person).or_default();
            shown.push((share.number, picture));
        }
    }
    for (entity, person, screens) in &people {
        let shown = wanted.remove(&entity).unwrap_or_default();
        if screens.map_or(shown.is_empty(), |it| it.shown == shown) {
            continue;
        }
        if let Some(old) = screens {
            commands.entity(old.stand).despawn();
        }
        if shown.is_empty() {
            commands.entity(entity).remove::<Screens>();
            continue;
        }
        let room = if shown.len() > 1 { ROOM_OF_TWO } else { ROOM };
        let shape = |(_, picture): &(u32, Picture)| {
            let shape = picture.as_ref().map(|(_, size)| size.as_vec2());
            fitting(shape.unwrap_or(USUAL_SHAPE), room)
        };
        let sizes: Vec<Vec2> = shown.iter().map(shape).collect();
        let gaps = GAP * (shown.len() - 1) as f32;
        let width = sizes.iter().map(|it| it.x).sum::<f32>() + gaps;
        let height = sizes.iter().map(|it| it.y).fold(0.0, f32::max);
        let rim = matte(PLATE).rim(name_color(&person.member.name), 0.9);
        let rim = paints.add(rim);
        let stand = (Transform::default(), Visibility::default());
        let stand = commands.spawn((stand, ChildOf(entity))).id();
        let stem = part(
            &shapes.cylinder,
            [0.12, 0.3, 0.12],
            [0.0, BOTTOM - 0.12, 0.0],
            &kit.stem,
        );
        commands.spawn((stem, ChildOf(entity), StemOf(stand)));
        let mut left = -width / 2.0;
        for ((number, picture), size) in shown.iter().zip(sizes) {
            let middle = Vec3::new(left + size.x / 2.0, BOTTOM + FRAME + size.y / 2.0, 0.0);
            left += size.x + GAP;
            let frame = (size + 2.0 * FRAME).extend(0.07).to_array();
            let frame = part(&shapes.block, frame, middle.to_array(), &rim);
            commands.spawn((frame, ChildOf(stand)));
            let look = match picture {
                None => kit.dark.clone(),
                Some((image, _)) => pictures.add(StandardMaterial {
                    base_color_texture: Some(image.clone()),
                    unlit: true,
                    ..default()
                }),
            };
            let place = Transform::from_translation(middle + Vec3::Z * 0.037);
            let pane = (
                Mesh3d(kit.pane.clone()),
                MeshMaterial3d(look),
                place.with_scale(size.extend(1.0)),
                ChildOf(stand),
            );
            let pane = commands.spawn(pane).id();
            commands.spawn(over(pane, *number));
        }
        commands.entity(entity).insert(Screens {
            stand,
            shown,
            above: Vec2::Y * (BOTTOM + height + 2.0 * FRAME - HEAD),
            width: width + 2.0 * FRAME,
        });
    }
}

/// Holds up a stand, and goes with it.
#[derive(Component)]
struct StemOf(Entity);

/// The part of the tower that a screen belongs in, along X.
fn span(at: Vec3) -> (f32, f32) {
    let area = Area::of(at.to_array());
    let sign = area.side().map_or(1.0, |side| side.sign());
    let (from, to) = match area {
        Area::Lift => (-LIFT_EDGE, LIFT_EDGE),
        Area::Lobby(_) => (LIFT_EDGE, LOBBY_EDGE),
        // It only ends where the tower does.
        Area::Corridor(_) => (LIFT_EDGE, f32::INFINITY),
        Area::Room(_, room) => {
            let from = LOBBY_EDGE + room as f32 * ROOM_WIDTH;
            (from, from + ROOM_WIDTH)
        }
    };
    if sign < 0.0 { (-to, -from) } else { (from, to) }
}

/// Keeps screens out of walls.
fn slide(
    mut commands: Commands,
    time: Res<Time>,
    mut people: Query<(&Transform, &mut Screens)>,
    mut stands: Query<&mut Transform, Without<Screens>>,
    stems: Query<(Entity, &StemOf)>,
) {
    let progress = 1.0 - (-SLIDE_RATE * time.delta_secs()).exp();
    for (at, mut screens) in &mut people {
        let Ok(mut stand) = stands.get_mut(screens.stand) else {
            continue;
        };
        let (from, to) = span(at.translation);
        let half = screens.width / 2.0 + 0.05;
        let x = at.translation.x;
        let aside = x.max(from + half).min(to - half) - x;
        let aside = stand.translation.x + (aside - stand.translation.x) * progress;
        if (aside - stand.translation.x).abs() > 0.001 {
            stand.translation.x = aside;
            screens.above.x = aside;
        }
    }
    for (stem, StemOf(stand)) in &stems {
        if !stands.contains(*stand) {
            commands.entity(stem).despawn();
        }
    }
}

fn over(pane: Entity, number: u32) -> impl Bundle {
    let node = Node {
        position_type: PositionType::Absolute,
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        overflow: Overflow::clip(),
        ..default()
    };
    (
        Cover { pane, number },
        Action::Look(number),
        Hovered::default(),
        node,
        Visibility::Hidden,
        ZIndex(-3),
    )
}

/// The words on a [`Cover`].
#[derive(Component)]
struct Words;

/// Says what a click does.
fn label_covers(
    mut commands: Commands,
    films: NonSend<Films>,
    viewing: Res<Viewing>,
    fonts: Res<Fonts>,
    covers: Query<(Entity, &Cover, &Node, &Hovered, Option<&Children>)>,
    texts: Query<(&Children, &Words)>,
    mut words: Query<&mut Text>,
) {
    for (entity, cover, node, hovered, children) in &covers {
        let is_wanted = viewing.wanted.contains(&cover.number);
        let has_picture = films.of(Source::Other(cover.number)).is_some();
        let is_near = viewing.near.contains(&cover.number);
        let text = match (is_wanted, has_picture) {
            // Whoever looks from this far away sees that without words.
            _ if !matches!(node.width, Val::Px(width) if width > ROOM_FOR_WORDS) => "",
            (false, _) => "Watch",
            (true, false) if is_near => "Waiting for the picture",
            (true, false) => "Come closer",
            (true, true) if hovered.get() => "Enlarge",
            (true, true) => "",
        };
        let pill = children.and_then(|it| it.iter().find_map(|it| texts.get(it).ok()));
        if let Some((inner, _)) = pill
            && let Ok(mut old) = words.get_mut(inner[0])
            && old.0 == text
        {
            old.bypass_change_detection();
            continue;
        }
        commands.entity(entity).despawn_related::<Children>();
        if text.is_empty() {
            continue;
        }
        let is_offer = text == "Watch";
        let node = Node {
            padding: UiRect::axes(px(12), px(5)),
            border_radius: BorderRadius::all(px(10)),
            flex_shrink: 0.0,
            ..default()
        };
        let back = if is_offer { YOU } else { PANEL.with_alpha(0.8) };
        let color = if is_offer { Color::BLACK } else { TEXT };
        commands.entity(entity).with_children(|cover| {
            cover
                .spawn((Words, node, BackgroundColor(back), Pickable::IGNORE))
                .with_child((
                    Text::new(text),
                    fonts.bold(14.0),
                    TextColor(color),
                    TextLayout::no_wrap(),
                    Pickable::IGNORE,
                ));
        });
    }
}

/// Keeps covers in front of their screens.
fn cover(
    mut commands: Commands,
    camera: Single<(&Camera, &GlobalTransform)>,
    panes: Query<&GlobalTransform>,
    mut covers: Query<(Entity, &Cover, &mut Node, &mut Visibility)>,
) {
    let (camera, eye) = *camera;
    for (entity, cover, mut node, mut visibility) in &mut covers {
        let Ok(pane) = panes.get(cover.pane) else {
            commands.entity(entity).despawn();
            continue;
        };
        let corner = |x: f32, y: f32| {
            let at = pane.transform_point(Vec3::new(x, y, 0.0));
            camera.world_to_viewport(eye, at).ok()
        };
        let corners = [(-0.5, 0.5), (0.5, 0.5), (-0.5, -0.5), (0.5, -0.5)];
        let corners: Option<Vec<Vec2>> = corners.map(|(x, y)| corner(x, y)).into_iter().collect();
        let area = corners.and_then(|it| Some(Rect::from_corners(*it.first()?, *it.last()?)));
        let is_hidden = is_behind_floor(eye.translation(), pane.translation());
        let Some(area) = area.filter(|_| !is_hidden) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        visibility.set_if_neq(Visibility::Inherited);
        let place = [area.min.x, area.min.y, area.width(), area.height()];
        let [left, top, width, height] = place.map(|it| px(it.round()));
        if (node.left, node.top, node.width, node.height) != (left, top, width, height) {
            (node.left, node.top, node.width, node.height) = (left, top, width, height);
        }
    }
}

/// Covers everything with what fills the window.
#[derive(Component)]
struct Filled;
#[derive(Component)]
struct FilledPicture;
#[derive(Component)]
struct FilledTitle;
/// Holds previews of what the user shares.
#[derive(Component)]
pub struct Previews;

const FOOTER: f32 = 52.0;
/// The page's own text field, on phones.
const FIELD: f32 = 64.0;

fn build(mut commands: Commands, fonts: Res<Fonts>, touch: Res<TouchScreen>) {
    let whole = Node {
        position_type: PositionType::Absolute,
        width: percent(100),
        height: percent(100),
        flex_direction: FlexDirection::Column,
        display: Display::None,
        padding: UiRect::bottom(px(if touch.0 { FIELD } else { 0.0 })),
        ..default()
    };
    let middle = Node {
        flex_grow: 1.0,
        min_height: px(0),
        align_items: AlignItems::Center,
        justify_content: JustifyContent::Center,
        ..default()
    };
    let footer = Node {
        height: px(FOOTER),
        flex_shrink: 0.0,
        align_items: AlignItems::Center,
        column_gap: px(8),
        padding: UiRect::axes(px(16), px(0)),
        ..default()
    };
    commands
        .spawn((
            Filled,
            whole,
            BackgroundColor(Color::BLACK),
            GlobalZIndex(2),
        ))
        .with_children(|whole| {
            whole.spawn((middle, Action::Shrink)).with_child((
                FilledPicture,
                ImageNode::default(),
                Node::default(),
                Pickable::IGNORE,
            ));
            whole.spawn(footer).with_children(|footer| {
                let node = Node {
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    ..default()
                };
                footer.spawn((
                    FilledTitle,
                    Text::default(),
                    fonts.bold(15.0),
                    TextColor(TEXT),
                    node,
                ));
                for action in [Action::StopWatching, Action::Shrink] {
                    let words = action_text(action, &fonts);
                    footer.spawn(button(action)).with_child(words);
                }
            });
        });
}

#[allow(clippy::too_many_arguments, reason = "it changes several nodes")]
fn fill(
    client: NonSend<Client>,
    films: NonSend<Films>,
    viewing: Res<Viewing>,
    touch: Res<TouchScreen>,
    camera: Single<&Camera>,
    mut whole: Single<&mut Node, (With<Filled>, Without<FilledPicture>)>,
    mut picture: Single<(&mut ImageNode, &mut Node), With<FilledPicture>>,
    mut title: Single<&mut Text, With<FilledTitle>>,
) {
    let display = match viewing.filled {
        Some(_) => Display::Flex,
        None => Display::None,
    };
    if whole.display != display {
        whole.display = display;
    }
    let Some(number) = viewing.filled else {
        // Nobody has to keep the picture.
        if picture.0.image != ImageNode::default().image {
            *picture.0 = ImageNode::default();
        }
        return;
    };
    let voice = client.0.voice.borrow();
    if let Some((share, _)) = voice.shown().find(|(share, _)| share.number == number) {
        title.set_if_neq(Text::new(voice.share_title(share)));
    }
    let film = films.of(Source::Other(number));
    let (Some((image, shape)), Some(window)) = (film, camera.logical_viewport_size()) else {
        return;
    };
    let below = FOOTER + if touch.0 { FIELD } else { 0.0 };
    let room = Vec2::new(window.x, (window.y - below).max(1.0));
    let size = fitting(shape.as_vec2(), room).floor();
    if picture.0.image != image {
        picture.0.image = image;
    }
    let (width, height) = (px(size.x), px(size.y));
    if (picture.1.width, picture.1.height) != (width, height) {
        (picture.1.width, picture.1.height) = (width, height);
    }
}

/// Shows the user what they share, and to whom.
fn preview(
    mut commands: Commands,
    client: NonSend<Client>,
    films: NonSend<Films>,
    list: Single<Entity, With<Previews>>,
    fonts: Res<Fonts>,
    mut shown: Local<Vec<(usize, Picture, String)>>,
) {
    let voice = client.0.voice.borrow();
    let shares = voice.sharing().filter_map(|share| {
        let place = share.place?;
        let picture = films.of(Source::Own(place));
        Some((place, picture, voice.share_audience(share)))
    });
    let shares: Vec<_> = shares.collect();
    if shares == *shown {
        return;
    }
    let mut list = commands.entity(*list);
    list.despawn_related::<Children>();
    list.with_children(|list| {
        for (place, picture, audience) in &shares {
            let node = Node {
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                row_gap: px(4),
                margin: UiRect::top(px(6)),
                ..default()
            };
            list.spawn(node).with_children(|share| {
                if let Some((image, shape)) = picture {
                    let size = fitting(shape.as_vec2(), PREVIEW);
                    let node = Node {
                        width: px(size.x),
                        height: px(size.y),
                        border_radius: BorderRadius::all(px(8)),
                        ..default()
                    };
                    share.spawn((ImageNode::new(image.clone()), node));
                }
                share.spawn((Text::new(audience), fonts.regular(13.0), TextColor(MUTED)));
                let action = Action::StopShare(*place);
                let words = action_text(action, &fonts);
                share.spawn(button(action)).with_child(words);
            });
        }
    });
    *shown = shares;
}

const PREVIEW: Vec2 = Vec2::new(170.0, 110.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_fit_wherever_people_are() {
        for x in [-30.0, -20.9, -14.1, -5.0, 0.0, 3.9, 13.9, 14.2, 27.0] {
            let (from, to) = span(Vec3::new(x, 0.0, -2.0));
            assert!(from <= x && x <= to, "{x} in {from} to {to}");
            assert!(to - from > 2.0 * ROOM_OF_TWO.x + GAP + 0.3, "{x}");
        }
        assert_eq!(fitting(Vec2::new(1920.0, 1080.0), ROOM).x, 2.4);
        let upright = fitting(Vec2::new(500.0, 1000.0), ROOM);
        assert!((upright - Vec2::new(0.85, 1.7)).length() < 0.001);
    }
}
