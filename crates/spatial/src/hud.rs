//! What is on the screen in front of the tower, and the keys that go with it.

use beamspeak_core::{NAME_DOTS, Status, glint, name_dots};
use beamspeak_tower as tower;
use beamspeak_tower::{Area, Lift, Side, Slot};
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::picking::events::PointerClick;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;

use crate::arrange::Arranging;
use crate::films::can_share_screens;
use crate::look::{FAILED, Fonts, MUTED, PANEL, RAISED, SYSTEM, TEXT, YOU, name_color};
use crate::phone::Phone;
use crate::screens::{Choosing, Previews, Viewing};
use crate::start;
use crate::touch::TouchScreen;
use crate::world::{Access, Client, Person, Player, Tower, Typing, in_earshot};

/// How many floors the panel shows, below and above the user.
const FLOORS_LISTED: usize = 5;
const FLOORS_ON_PHONES: usize = 2;
const PEOPLE_LISTED: usize = 8;
const ACTIVITY_DOTS: usize = 12;

pub fn plugin(app: &mut App) {
    app.add_observer(press_button)
        .add_systems(Startup, build)
        .add_systems(
            Update,
            (
                press_keys,
                (
                    show_place,
                    show_activity,
                    show_people,
                    show_floors,
                    show_buttons,
                    show_typing,
                ),
            )
                .chain(),
        );
}

/// What a button or key does.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Voice,
    Mute,
    Captions,
    Up,
    Down,
    /// Send the lift to a floor.
    Lift(usize),
    /// Send the lift to the user.
    Call,
    Arrange,
    Say,
    SignIn,
    /// Open chat and settings.
    Text,
    /// Take out the phone, or put it away.
    Phone,
    /// Leave what is on the phone.
    Back,
    /// Open a conversation, by its place in the list.
    Direct(usize),
    /// Begin one with a contact.
    WriteTo(usize),
    /// Ask someone in the tower to be a contact.
    Ask(usize),
    /// Answer someone who asked.
    Accept(usize),
    Decline(usize),
    /// Join or leave voice in the conversation on the phone.
    Talk,
    /// Answer a call that rings, by its place in the list, or refuse it.
    Answer(usize),
    Refuse(usize),
    /// Show people nearby a screen or window, or what the camera sees.
    ShareScreen,
    ShareCamera,
    /// End what the user shares in this place.
    StopShare(usize),
    /// Watch something, or fill the window with it.
    Look(u32),
    /// No longer fill the window.
    Shrink,
    StopWatching,
}

#[derive(Component)]
struct PlaceText;
#[derive(Component)]
struct StatusText;

/// Shown while something is under way.
#[derive(Component)]
struct Activity;

/// A dot of that, by its place.
#[derive(Component)]
struct Glint(usize);
#[derive(Component)]
struct PeopleList;
#[derive(Component)]
struct FloorList;
#[derive(Component)]
struct SayText;
/// The words on a button.
#[derive(Component)]
struct ButtonText(Action);

pub fn panel() -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(12)),
            row_gap: px(4),
            border_radius: BorderRadius::all(px(16)),
            ..default()
        },
        BackgroundColor(PANEL),
    )
}

fn build(mut commands: Commands, fonts: Res<Fonts>, touch: Res<TouchScreen>) {
    let touch = touch.0;
    commands
        .spawn(panel())
        .entry::<Node>()
        .and_modify(move |mut node| {
            node.left = px(16);
            node.top = px(16);
            // The floors need the other half of a phone.
            node.max_width = if touch { percent(50) } else { px(300) };
        })
        .entity()
        .with_children(|panel| {
            panel.spawn((
                PlaceText,
                Text::default(),
                fonts.bold(18.0),
                TextColor(TEXT),
            ));
            panel.spawn((
                StatusText,
                Text::default(),
                fonts.regular(13.0),
                TextColor(MUTED),
            ));
            panel
                .spawn((
                    Activity,
                    Node {
                        column_gap: px(3),
                        margin: UiRect::vertical(px(4)),
                        ..default()
                    },
                ))
                .with_children(|line| {
                    for index in 0..ACTIVITY_DOTS {
                        line.spawn((Glint(index), dot(4.0, SYSTEM)));
                    }
                });
            panel.spawn((
                PeopleList,
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(2),
                    ..default()
                },
            ));
            let column = Node {
                flex_direction: FlexDirection::Column,
                ..default()
            };
            panel.spawn((Previews, column));
        });
    commands
        .spawn((FloorList, panel()))
        .entry::<Node>()
        .and_modify(|mut node| {
            node.right = px(16);
            node.top = px(16);
            node.padding = UiRect::all(px(6));
            node.row_gap = px(2);
        });

    let bar = Node {
        position_type: PositionType::Absolute,
        // Phones have the page's own text field there.
        bottom: px(if touch { 72 } else { 16 }),
        width: percent(100),
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::Center,
        row_gap: px(8),
        ..default()
    };
    commands
        .spawn((bar, Pickable::IGNORE))
        .with_children(|bar| {
            bar.spawn((
                Action::Say,
                Hovered::default(),
                Node {
                    min_width: px(380),
                    max_width: px(640),
                    display: if touch { Display::None } else { Display::Flex },
                    padding: UiRect::axes(px(14), px(9)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                    ..default()
                },
                BackgroundColor(PANEL),
                BorderColor::all(RAISED),
            ))
            .with_child((
                SayText,
                Text::default(),
                fonts.regular(15.0),
                TextColor(MUTED),
            ));
            bar.spawn((
                Node {
                    column_gap: px(6),
                    max_width: percent(94),
                    flex_wrap: FlexWrap::Wrap,
                    justify_content: JustifyContent::Center,
                    padding: UiRect::all(px(6)),
                    border_radius: BorderRadius::all(px(16)),
                    ..default()
                },
                BackgroundColor(PANEL),
            ))
            .with_children(|buttons| {
                for action in [
                    Action::SignIn,
                    Action::Voice,
                    Action::Mute,
                    Action::Captions,
                    Action::ShareScreen,
                    Action::ShareCamera,
                    Action::Phone,
                    Action::Call,
                    Action::Up,
                    Action::Down,
                    Action::Arrange,
                    Action::Text,
                ] {
                    let words = action_text(action, &fonts);
                    buttons.spawn(button(action)).with_child(words);
                }
            });
        });
}

pub fn button(action: Action) -> impl Bundle {
    (
        action,
        Hovered::default(),
        Node {
            padding: UiRect::axes(px(12), px(7)),
            border_radius: BorderRadius::all(px(10)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    )
}

/// The words that go with it, for in a [`button`].
pub fn action_text(action: Action, fonts: &Fonts) -> impl Bundle + use<> {
    (
        ButtonText(action),
        Text::default(),
        fonts.bold(14.0),
        TextColor(TEXT),
    )
}

/// What it takes to do anything.
#[derive(bevy::ecs::system::SystemParam)]
struct Controls<'w, 's> {
    client: NonSend<'w, Client>,
    tower: Res<'w, Tower>,
    typing: ResMut<'w, Typing>,
    arranging: ResMut<'w, Arranging>,
    phone: ResMut<'w, Phone>,
    panels: ResMut<'w, crate::panels::Panels>,
    viewing: ResMut<'w, Viewing>,
    choosing: NonSendMut<'w, Choosing>,
    player: Single<'w, 's, &'static Transform, With<Player>>,
}

impl Controls<'_, '_> {
    fn here(&self) -> usize {
        tower::nearest_floor(self.player.translation.y)
    }

    fn on_lift(&self) -> bool {
        Area::of(self.player.translation.to_array()) == Area::Lift
    }

    /// Whether there is any point in this now.
    fn offers(&self, action: Action) -> bool {
        let state = self.client.0.state.borrow();
        let last = self.tower.layout.floors.len().saturating_sub(1);
        match action {
            Action::Voice => state.in_voice || state.is_online(),
            Action::Mute => state.in_voice || self.client.0.call.borrow().is_some(),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Captions => {
                state.in_voice || state.captioning || self.client.0.call.borrow().is_some()
            }
            #[cfg(target_arch = "wasm32")]
            Action::Captions => beamspeak_browser::captions::available(&self.client.0),
            Action::Up => self.on_lift() && self.tower.destination() < last,
            Action::Down => self.on_lift() && self.tower.destination() > 0,
            Action::Call => {
                let away = self.tower.destination() != self.here()
                    || Lift::floor_at(self.tower.height) != Some(self.here());
                !self.on_lift() && away
            }
            Action::Arrange => self.tower.writable,
            Action::Say => state.is_online() && !self.phone.is_closed(&self.client),
            Action::SignIn => matches!(state.status, Status::SignIn(_)),
            Action::Text => start::HAS_TEXT_CLIENT,
            Action::Lift(_) => state.is_online(),
            Action::Phone => state.has_directs || self.phone.is_out(),
            Action::Talk => self.phone.is_ready(&self.client),
            Action::Back | Action::Direct(_) | Action::WriteTo(_) => true,
            Action::Ask(_) | Action::Accept(_) | Action::Decline(_) => true,
            Action::Answer(_) | Action::Refuse(_) => true,
            Action::ShareScreen => state.can_share && state.in_voice && can_share_screens(),
            Action::ShareCamera => state.can_share && state.in_voice,
            Action::StopShare(_) | Action::Look(_) => true,
            Action::Shrink | Action::StopWatching => self.viewing.is_filled(),
        }
    }

    fn perform(&mut self, action: Action) {
        if self.panels.open()
            && !matches!(
                action,
                Action::Voice
                    | Action::Mute
                    | Action::Captions
                    | Action::Text
                    | Action::ShareCamera
                    | Action::ShareScreen
                    | Action::StopShare(_)
                    | Action::Look(_)
            )
        {
            return;
        }
        if !self.offers(action) {
            return;
        }
        let (client, tower) = (&*self.client, &*self.tower);
        match action {
            Action::Voice => client
                .0
                .update(|client| client.set_voice(!client.state().in_voice)),
            Action::Mute => client
                .0
                .update(|client| client.set_muted(!client.state().muted)),
            #[cfg(target_arch = "wasm32")]
            Action::Captions => beamspeak_browser::captions::toggle(&client.0),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Captions => client
                .0
                .update(|client| client.set_captions(!client.state().captioning)),
            Action::Up => tower.send_lift(client, tower.destination() + 1),
            Action::Down => tower.send_lift(client, tower.destination().saturating_sub(1)),
            Action::Lift(floor) => tower.send_lift(client, floor),
            Action::Call => tower.send_lift(client, self.here()),
            Action::Arrange => self.arranging.toggle(),
            Action::Say => self.typing.0 = Some(String::new()),
            Action::SignIn => {
                #[cfg(target_arch = "wasm32")]
                start::pin_server(&client.0.state.borrow().server);
                self.client.0.sign_in();
            }
            Action::Text => {
                if self.arranging.is_on() {
                    self.arranging.toggle();
                }
                self.panels
                    .toggle(client, &mut self.phone, &mut self.typing);
            }
            Action::Phone => self.phone.toggle(client, &mut self.typing),
            Action::Back => self.phone.back(client, &mut self.typing),
            Action::Direct(index) => self.phone.show_listed(index, client, &mut self.typing),
            Action::WriteTo(index) => self.phone.write_to_contact(index, client),
            Action::Ask(index) => self.phone.ask_nearby(index, client),
            Action::Accept(index) => self.phone.answer(index, true, client),
            Action::Decline(index) => self.phone.answer(index, false, client),
            Action::Talk => self.phone.talk(client),
            Action::Answer(index) => self.phone.take_call(index, client, &mut self.typing),
            Action::Refuse(index) => self.phone.refuse_call(index, client),
            Action::ShareScreen | Action::ShareCamera if self.choosing.is_on() => {}
            Action::ShareScreen | Action::ShareCamera | Action::Look(_) => {
                if self.panels.open() {
                    self.panels
                        .toggle(client, &mut self.phone, &mut self.typing);
                }
                match action {
                    Action::ShareScreen => self.choosing.screen(client),
                    Action::ShareCamera => self.choosing.camera(client),
                    Action::Look(number) => self.viewing.look(number),
                    _ => unreachable!(),
                }
            }
            Action::StopShare(place) => client.0.update(move |client| client.stop_share(place)),
            Action::Shrink => self.viewing.shrink(),
            Action::StopWatching => self.viewing.leave(),
        }
    }
}

fn press_button(press: On<PointerClick>, buttons: Query<&Action>, mut controls: Controls) {
    if press.button == PointerButton::Primary
        && let Ok(action) = buttons.get(press.entity)
    {
        controls.perform(*action);
    }
}

fn press_keys(mut events: MessageReader<KeyboardInput>, mut controls: Controls) {
    for event in events.read().filter(|event| event.state.is_pressed()) {
        if controls.panels.open()
            && !matches!(event.key_code, KeyCode::F2 | KeyCode::F3 | KeyCode::F4)
        {
            controls
                .panels
                .key(event, &controls.client, &mut controls.typing);
            continue;
        }
        // The same keys as in the other clients work even while typing.
        let action = match event.key_code {
            _ if event.repeat => None,
            KeyCode::F2 => Some(Action::Voice),
            KeyCode::F3 => Some(Action::Mute),
            KeyCode::F4 => Some(Action::Captions),
            KeyCode::Escape if controls.viewing.is_filled() => Some(Action::Shrink),
            _ if controls.typing.0.is_some() => None,
            KeyCode::KeyV => Some(Action::Voice),
            KeyCode::KeyM => Some(Action::Mute),
            KeyCode::KeyC => Some(Action::Captions),
            KeyCode::KeyR | KeyCode::PageUp => Some(Action::Up),
            KeyCode::KeyF | KeyCode::PageDown => Some(Action::Down),
            KeyCode::KeyE => Some(Action::Call),
            KeyCode::KeyT => Some(Action::Arrange),
            KeyCode::KeyX => Some(Action::Text),
            KeyCode::KeyP => Some(Action::Phone),
            KeyCode::KeyG => Some(Action::ShareScreen),
            KeyCode::KeyB => Some(Action::ShareCamera),
            KeyCode::Escape if controls.phone.is_out() => Some(Action::Back),
            KeyCode::Enter | KeyCode::NumpadEnter if controls.offers(Action::SignIn) => {
                Some(Action::SignIn)
            }
            KeyCode::Enter | KeyCode::NumpadEnter => Some(Action::Say),
            _ => None,
        };
        if let Some(action) = action {
            controls.perform(action);
            continue;
        }
        // What cannot be sent stays, so that it can be sent later.
        let ready = !event.repeat && controls.phone.is_ready(&controls.client);
        let Some(line) = &mut controls.typing.0 else {
            continue;
        };
        match &event.logical_key {
            Key::Enter if ready => {
                let line = std::mem::take(line).trim().to_string();
                controls.typing.0 = None;
                controls.phone.enter(line, &controls.client);
            }
            Key::Escape => controls.typing.0 = None,
            Key::Backspace => drop(line.pop()),
            _ => {
                let text = event.text.as_deref().unwrap_or_default();
                let room = beamspeak_core::MAX_TEXT_BYTES.saturating_sub(line.len() + 4);
                if text.len() <= room {
                    line.extend(text.chars().filter(|c| !c.is_control()));
                }
            }
        }
    }
}

fn show_place(
    client: NonSend<Client>,
    tower: Res<Tower>,
    access: Res<Access>,
    viewing: Res<Viewing>,
    player: Single<&Transform, With<Player>>,
    mut place: Single<&mut Text, (With<PlaceText>, Without<StatusText>)>,
    mut status: Single<(&mut Text, &mut TextColor), With<StatusText>>,
) {
    let state = client.0.state.borrow();
    place.set_if_neq(Text(name_place(&tower, &player)));
    let trouble = state.status.trouble();
    let (text, color) = if let Some(preview) = &state.preview {
        let action = if cfg!(target_arch = "wasm32") {
            "Open the text view to accept."
        } else {
            "Press X to review the invite."
        };
        let text = format!("{}. {action}", preview.title());
        (text, SYSTEM)
    } else if let Some(trouble) = trouble {
        let refused = matches!(state.status, Status::Refused(_));
        (trouble, if refused { FAILED } else { SYSTEM })
    } else if !state.is_online() {
        ("Connecting".into(), MUTED)
    } else if let Some(problem) = viewing.problem() {
        (problem.into(), FAILED)
    } else if let Some(tip) = &state.tip {
        (tip.clone(), SYSTEM)
    } else if state.is_guest {
        let text = "You are a guest of some channels here, which are not in the tower.";
        (text.into(), SYSTEM)
    } else if !tower.is_known() {
        let text = "There is no tower on this server. Whoever runs it can add one with --tower.";
        (text.into(), SYSTEM)
    } else if let Some(problem) = turned_away(&tower, &access, &player) {
        (problem, FAILED)
    } else if state.in_voice && client.0.call.borrow().is_some() && !state.muted {
        ("Your mic is live in the tower and the call.".into(), SYSTEM)
    } else if state.in_voice {
        (state.voice_summary(), MUTED)
    } else {
        ("Tower voice is off".into(), MUTED)
    };
    status.0.set_if_neq(Text(text));
    status.1.set_if_neq(TextColor(color));
}

fn show_activity(
    client: NonSend<Client>,
    time: Res<Time>,
    mut line: Single<&mut Node, With<Activity>>,
    mut dots: Query<(&Glint, &mut BackgroundColor)>,
) {
    let state = client.0.state.borrow();
    let is_active = state.is_waiting() || state.is_voice_waiting();
    let display = if is_active {
        Display::Flex
    } else {
        Display::None
    };
    if line.display != display {
        line.display = display;
    }
    if !is_active {
        return;
    }
    for (Glint(index), mut color) in &mut dots {
        let at = *index as f32 / (ACTIVITY_DOTS - 1) as f32;
        color.0 = SYSTEM.with_alpha(glint(at, time.elapsed_secs()));
    }
}

fn dot(size: f32, color: Color) -> impl Bundle {
    let node = Node {
        width: px(size),
        height: px(size),
        border_radius: BorderRadius::MAX,
        ..default()
    };
    (node, BackgroundColor(color))
}

/// The dots that go with a name.
pub fn show_face(parent: &mut ChildSpawnerCommands, name: &str) {
    const PITCH: f32 = 4.0;
    let side = px(PITCH * NAME_DOTS as f32);
    let picture = Node {
        width: side,
        height: side,
        flex_shrink: 0.0,
        ..default()
    };
    let dots = name_dots(name);
    let cells = (0..NAME_DOTS).flat_map(|row| (0..NAME_DOTS).map(move |column| (row, column)));
    let lit = cells.filter(|&(row, column)| dots[row][column]);
    parent
        .spawn(picture)
        .with_children(|picture| show_dots(picture, PITCH, name_color(name), lit));
}

/// Dots at these rows and columns. Those on whole pixels do not run together.
pub fn show_dots(
    picture: &mut ChildSpawnerCommands,
    pitch: f32,
    color: Color,
    lit: impl Iterator<Item = (usize, usize)>,
) {
    for (row, column) in lit {
        picture
            .spawn(dot(pitch - 1.0, color))
            .entry::<Node>()
            .and_modify(move |mut node| {
                node.position_type = PositionType::Absolute;
                node.left = px(column as f32 * pitch);
                node.top = px(row as f32 * pitch);
            });
    }
}

/// Why the user cannot go where they seem to be going.
fn turned_away(tower: &Tower, access: &Access, player: &Transform) -> Option<String> {
    /// From the edge of the lift, in meters.
    const NEAR: f32 = 1.5;
    let x = player.translation.x;
    let side = if x < 0.0 { Side::Left } else { Side::Right };
    let floor = tower::nearest_floor(player.translation.y);
    let slot = Slot { floor, side };
    if (x.abs() - tower::LIFT_EDGE).abs() > NEAR {
        return None;
    }
    let problem = access.problem(tower, slot)?;
    Some(format!("{}: {problem}", tower.layout.site(slot)?.name))
}

fn name_place(tower: &Tower, player: &Transform) -> String {
    if !tower.is_known() {
        return "BeamSpeak".into();
    }
    let floor = tower::nearest_floor(player.translation.y);
    let site = |side: Side| tower.layout.site(Slot { floor, side });
    let area = Area::of(player.translation.to_array());
    match (area, area.side().and_then(site)) {
        (Area::Room(_, room), Some(site)) => match site.rooms.get(room) {
            Some(room) => format!("# {room} at {}", site.name),
            None => site.name.clone(),
        },
        (Area::Lobby(_), Some(site)) => format!("{}, lobby", site.name),
        (Area::Corridor(_), Some(site)) => format!("{}, corridor", site.name),
        _ => format!("Lift, floor {}", floor + 1),
    }
}

/// Lists whoever is in earshot, the nearest first.
fn show_people(
    mut commands: Commands,
    list: Single<Entity, With<PeopleList>>,
    player: Single<&Transform, With<Player>>,
    people: Query<(&Person, &Transform), Without<Player>>,
    fonts: Res<Fonts>,
    mut shown: Local<Vec<(String, bool, bool, bool)>>,
) {
    let mut near: Vec<_> = people
        .iter()
        .filter(|(_, at)| in_earshot(&player, at))
        .map(|(person, at)| (at.translation.distance(player.translation), &person.member))
        .collect();
    near.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    let more = near.len().saturating_sub(PEOPLE_LISTED);
    let mut rows: Vec<_> = near
        .iter()
        .take(PEOPLE_LISTED)
        .map(|(_, member)| (member.name.clone(), member.in_voice, member.speaking, true))
        .collect();
    if more > 0 {
        rows.push((format!("and {more} more"), false, false, false));
    }
    if rows == *shown {
        return;
    }
    let mut list = commands.entity(*list);
    list.despawn_related::<Children>();
    list.with_children(|list| {
        for (name, in_voice, speaking, is_person) in &rows {
            let color = match (speaking, in_voice) {
                (true, _) => SYSTEM,
                (false, true) => name_color(name),
                (false, false) => MUTED,
            };
            list.spawn(Node {
                align_items: AlignItems::Center,
                column_gap: px(8),
                ..default()
            })
            .with_children(|row| {
                if *is_person {
                    show_face(row, name);
                }
                row.spawn((Text::new(name), fonts.regular(14.0), TextColor(color)));
            });
        }
    });
    *shown = rows;
}

/// The part of the tower around the user. Choosing a floor sends the lift.
fn show_floors(
    mut commands: Commands,
    list: Single<Entity, With<FloorList>>,
    tower: Res<Tower>,
    player: Single<&Transform, With<Player>>,
    fonts: Res<Fonts>,
    touch: Res<TouchScreen>,
    mut shown: Local<Option<(usize, usize)>>,
) {
    let here = tower::nearest_floor(player.translation.y);
    let now = Some((here, tower.destination()));
    if !tower.is_changed() && *shown == now {
        return;
    }
    *shown = now;
    let mut list = commands.entity(*list);
    list.despawn_related::<Children>();
    let around = if touch.0 {
        FLOORS_ON_PHONES
    } else {
        FLOORS_LISTED
    };
    let first = here.saturating_sub(around);
    let floors = tower.layout.floors.iter().enumerate().skip(first);
    let floors: Vec<_> = floors.take(2 * around + 1).collect();
    list.with_children(|list| {
        for (index, floor) in floors.into_iter().rev() {
            let sites = [&floor.left, &floor.right].into_iter().flatten();
            let names: Vec<_> = sites.map(|site| site.name.as_str()).collect();
            let number = if index == tower.destination() {
                YOU
            } else {
                MUTED
            };
            let mut row = list.spawn(button(Action::Lift(index)));
            row.entry::<Node>().and_modify(|mut node| {
                node.column_gap = px(10);
                node.padding = UiRect::axes(px(10), px(5));
                node.border = UiRect::left(px(3));
                node.border_radius = BorderRadius::all(px(4));
            });
            let mark = if index == here { YOU } else { Color::NONE };
            row.insert(BorderColor::all(mark));
            row.with_children(|row| {
                let color = if index == here { TEXT } else { MUTED };
                row.spawn((
                    Text::new((index + 1).to_string()),
                    fonts.bold(14.0),
                    TextColor(number),
                ));
                let names = names.join("  \u{b7}  ");
                row.spawn((Text::new(names), fonts.regular(14.0), TextColor(color)));
            });
        }
    });
}

fn show_buttons(
    controls: Controls,
    touch: Res<TouchScreen>,
    mut buttons: Query<(&Action, &Hovered, &mut Node, &mut BackgroundColor)>,
    mut texts: Query<(&ButtonText, &mut Text, &mut TextColor)>,
) {
    let (in_voice, muted, captioning) = {
        let state = controls.client.0.state.borrow();
        (state.in_voice, state.muted, state.captioning)
    };
    for (action, hovered, mut node, mut color) in &mut buttons {
        // These have no look of their own.
        if matches!(action, Action::Say | Action::Look(_)) {
            continue;
        }
        // Stays, so that nothing around it moves.
        let stays = matches!(action, Action::Lift(_) | Action::Talk);
        let display = if controls.offers(*action) || stays {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        let active = match action {
            Action::Arrange => controls.arranging.is_on(),
            Action::Captions => captioning,
            _ => false,
        };
        let shade = match hovered.get() {
            hovered if is_main(action, in_voice) => YOU.darker(if hovered { 0.08 } else { 0.0 }),
            true => RAISED.lighter(0.06),
            false if active => RAISED,
            false => Color::NONE,
        };
        color.set_if_neq(BackgroundColor(shade));
    }
    for (ButtonText(action), mut text, mut color) in &mut texts {
        let main = is_main(action, in_voice);
        let (phone, is_news) = controls.phone.news(&controls.client);
        color.set_if_neq(TextColor(match action {
            _ if main => Color::BLACK,
            Action::Phone if is_news => SYSTEM,
            _ => TEXT,
        }));
        let words = match action {
            Action::Voice if in_voice => "Leave voice (V)",
            Action::Voice => "Join voice (V)",
            Action::Mute if muted => "Unmute (M)",
            Action::Mute => "Mute (M)",
            Action::Captions => "Captions (C)",
            Action::Up => "Up (R)",
            Action::Down => "Down (F)",
            Action::Call => "Call the lift (E)",
            Action::Arrange if controls.arranging.is_on() => "Done (T)",
            Action::Arrange => "Arrange (T)",
            Action::SignIn => "Sign in (Enter)",
            Action::Text => "Chat & settings (X)",
            Action::Phone => phone,
            Action::ShareScreen => "Screen (G)",
            Action::ShareCamera => "Camera (B)",
            Action::StopShare(_) => "Stop sharing",
            Action::StopWatching => "Stop watching",
            Action::Shrink => "Back (Esc)",
            // These come with their words.
            Action::Lift(_) | Action::Say | Action::Back | Action::Talk => continue,
            Action::Direct(_) | Action::WriteTo(_) | Action::Ask(_) => continue,
            Action::Accept(_) | Action::Decline(_) => continue,
            Action::Answer(_) | Action::Refuse(_) | Action::Look(_) => continue,
        };
        // Without a keyboard, its keys are of no interest.
        let words = match words.split_once(" (") {
            Some((words, _)) if touch.0 => words,
            _ => words,
        };
        text.set_if_neq(Text::new(words));
    }
}

/// Whether this is the first thing to do here.
fn is_main(action: &Action, in_voice: bool) -> bool {
    match action {
        Action::SignIn => true,
        Action::Voice => !in_voice,
        _ => false,
    }
}

fn show_typing(
    panels: Res<crate::panels::Panels>,
    client: NonSend<Client>,
    typing: Res<Typing>,
    arranging: Res<Arranging>,
    phone: Res<Phone>,
    mut say: Single<(&mut Text, &mut TextColor), With<SayText>>,
) {
    let (text, color) = match &typing.0 {
        _ if panels.open() => ("Esc closes chat and settings.".into(), MUTED),
        _ if arranging.is_on() => {
            let text = "Drag servers and rooms to where you want them";
            (text.into(), YOU)
        }
        Some(line) => (format!("{line}_"), TEXT),
        None if phone.is_closed(&client) => ("You can only read this. WASD walks.".into(), MUTED),
        None => (
            format!("Press Enter to {}. WASD walks.", phone.purpose(&client)),
            MUTED,
        ),
    };
    say.0.set_if_neq(Text(text));
    say.1.set_if_neq(TextColor(color));
}
