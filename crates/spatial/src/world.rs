//! Who and what is where. Independent of how it looks.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f32::consts::TAU;
use std::time::Duration;

use beamspeak_core::{Destination, Guest, Member, Status, name_hue};
use beamspeak_tower as tower;
use beamspeak_tower::{Area, Layout, Lift, Slot};
use beamspeak_voice::proximity::Pose;
use bevy::prelude::*;

use crate::Engine;
use crate::touch::Stick;

const WALK_SPEED: f32 = 4.5;
const RUN_SPEED: f32 = 9.0;
/// How quickly people catch up with their latest position. Hides that these
/// arrive only 20 times per second.
const CATCH_UP_RATE: f32 = 12.0;
/// Longer pauses count as this, so that nobody steps through a wall.
const LONGEST_STEP: f32 = 0.05;

pub struct Client(pub Engine);

/// The tower as the home server describes it.
#[derive(Resource, Default)]
pub struct Tower {
    /// Without floors until it is known.
    pub layout: Layout,
    /// Whether the user may rearrange it.
    pub writable: bool,
    ride: Lift,
    /// How long ago the ride began.
    age: Duration,
    /// Where the lift is now.
    pub height: f32,
}

/// How it goes with the servers nearby, by URL.
#[derive(Resource, Default, PartialEq)]
pub struct Access(BTreeMap<String, Status>);

impl Access {
    /// `None` for servers that are too far away to ask.
    pub fn status(&self, tower: &Tower, slot: Slot) -> Option<&Status> {
        self.0.get(&tower.layout.site(slot)?.url)
    }

    /// Why a server does not let the user in, if that is certain.
    pub fn problem(&self, tower: &Tower, slot: Slot) -> Option<String> {
        match self.status(tower, slot)? {
            Status::Online | Status::Connecting => None,
            Status::Offline(reason) => Some(reason.clone()),
            Status::Refused(reason) => Some(reason.clone()),
            Status::SignIn(_) => Some("you have to sign in first".into()),
        }
    }
}

/// What the user is typing, if they are.
#[derive(Resource, Default)]
pub struct Typing(pub Option<String>);

/// Where the user begins.
#[derive(Resource)]
pub struct Start(pub Vec3);

/// The user, who also has a [`Person`].
#[derive(Component)]
pub struct Player;

/// Someone in the tower, or on a server in it.
#[derive(Component, PartialEq)]
pub struct Person {
    /// Without the pose, which changes with every step.
    pub member: Member,
    /// The server they are on, if they are not in the tower themselves.
    pub guest_of: Option<Destination>,
}

/// Where someone is heading.
#[derive(Component)]
pub struct Target(Vec3);

/// People by participant id, and by channel as well for guests.
#[derive(Resource, Default)]
pub struct Known(HashMap<(Option<Destination>, String), Entity>);

impl Known {
    /// Someone in the tower itself, by participant id.
    pub fn mate(&self, id: &str) -> Option<Entity> {
        self.0.get(&(None, id.to_string())).copied()
    }
}

/// The channels being visited, and how loud the user is there.
#[derive(Resource, Default)]
struct Visits(BTreeMap<Destination, f32>);

pub fn plugin(app: &mut App) {
    app.init_resource::<Tower>()
        .init_resource::<Access>()
        .init_resource::<Typing>()
        .init_resource::<Known>()
        .init_resource::<Visits>()
        .add_systems(Startup, spawn_player)
        .add_systems(
            Update,
            (
                follow_tower,
                follow_access,
                walk,
                visit,
                update_people,
                move_people,
            )
                .chain(),
        );
}

impl Tower {
    pub fn is_known(&self) -> bool {
        !self.layout.floors.is_empty()
    }

    /// Where the lift is going.
    pub fn destination(&self) -> usize {
        self.ride.to.min(self.layout.floors.len().saturating_sub(1))
    }

    pub fn send_lift(&self, client: &Client, floor: usize) {
        if floor < self.layout.floors.len() && floor != self.destination() {
            let ride = self.ride.sent(&self.layout, self.age, floor);
            client.0.update(move |client| {
                client.set_object(tower::CHANNEL, tower::LIFT, ride.to_json());
            });
        }
    }

    pub fn rearrange(&self, client: &Client, layout: &Layout) {
        let value = layout.to_json();
        client.0.update(move |client| {
            client.set_object(tower::CHANNEL, tower::LAYOUT, value);
        });
    }
}

fn spawn_player(mut commands: Commands, client: NonSend<Client>, start: Option<Res<Start>>) {
    // Spread people out a little, so they do not stand inside each other.
    let start = start.map(|start| start.0).unwrap_or_else(|| {
        let turn = name_hue(&client.0.state.borrow().name) * TAU;
        Vec3::new(turn.sin() * 2.4, 0.0, turn.cos() * 2.4 - 0.8)
    });
    commands.spawn((
        Player,
        Person {
            member: Member::default(),
            guest_of: None,
        },
        Transform::from_translation(start),
        Visibility::default(),
    ));
}

fn follow_tower(
    mut client: NonSendMut<Client>,
    time: Res<Time<Real>>,
    mut tower: ResMut<Tower>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    // Moves every frame, unlike the rest.
    let moving = tower.bypass_change_detection();
    moving.age += time.delta();
    let mut changed = false;
    while let Ok(object) = client.0.objects.try_recv() {
        match object.name.as_str() {
            tower::LIFT => {
                if let Some(ride) = Lift::parse(&object.value) {
                    moving.ride = ride;
                    moving.age = object.age;
                }
            }
            tower::LAYOUT => match Layout::parse(&object.value) {
                Ok(layout) => {
                    moving.layout = layout;
                    moving.writable = object.writable;
                    changed = true;
                }
                Err(err) => warn!("unusable tower: {err:#}"),
            },
            _ => {}
        }
    }
    moving.height = moving.ride.height(&moving.layout, moving.age);
    if changed {
        if !tower::is_inside(&tower.layout, player.translation.to_array()) {
            player.translation = Vec3::new(0.0, tower.height, 0.0);
        }
        tower.set_changed();
    }
}

/// Those whom a server turns away while they are there end up on the lift.
fn follow_access(
    mut client: NonSendMut<Client>,
    tower: Res<Tower>,
    mut access: ResMut<Access>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    let latest = client.0.access.borrow_and_update().clone();
    access.set_if_neq(Access(latest));
    let here = place(&player).and_then(|slot| access.status(&tower, slot));
    if let Some(Status::Refused(_) | Status::SignIn(_)) = here {
        player.translation = Vec3::new(0.0, tower.height, 0.0);
    }
}

/// Which server's place someone is in.
fn place(at: &Transform) -> Option<Slot> {
    let side = Area::of(at.translation.to_array()).side()?;
    let floor = tower::nearest_floor(at.translation.y);
    Some(Slot { floor, side })
}

#[allow(clippy::too_many_arguments, reason = "all of them matter to walking")]
fn walk(
    client: NonSend<Client>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    typing: Res<Typing>,
    stick: Res<Stick>,
    tower: Res<Tower>,
    access: Res<Access>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    if !tower.is_known() {
        return;
    }
    let direction = if typing.0.is_none() {
        direction(&keys)
    } else {
        Vec2::ZERO
    };
    let direction = (direction + stick.direction()).clamp_length_max(1.0);
    let running = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) || stick.is_running();
    let speed = if running { RUN_SPEED } else { WALK_SPEED };
    let step = direction * speed * time.delta_secs().min(LONGEST_STEP);
    let from = player.translation.to_array();
    let lets_in = |slot| access.status(&tower, slot) == Some(&Status::Online);
    let to = tower::walk(&tower.layout, lets_in, tower.height, from, step.to_array());
    let moved = Vec3::from_array(to);
    if player.translation != moved {
        player.translation = moved;
    }
    if player.is_changed() || tower.is_changed() {
        // Left and right are as on the screen, whichever way people face.
        let pose = Pose::at(to);
        let site = place(&player).and_then(|slot| tower.layout.site(slot));
        let url = site.map(|site| site.url.clone());
        client.0.update(move |client| {
            client.set_pose(pose);
            client.enter(url.as_deref());
        });
    }
}

/// Where the keys lead, as X and Z.
fn direction(keys: &ButtonInput<KeyCode>) -> Vec2 {
    use KeyCode::*;
    let axis = |positive: [KeyCode; 2], negative: [KeyCode; 2]| {
        f32::from(keys.any_pressed(positive)) - f32::from(keys.any_pressed(negative))
    };
    let right = axis([KeyD, ArrowRight], [KeyA, ArrowLeft]);
    let near = axis([KeyS, ArrowDown], [KeyW, ArrowUp]);
    Vec2::new(right, near).normalize_or_zero()
}

/// Connects to whatever is in earshot.
fn visit(
    client: NonSend<Client>,
    tower: Res<Tower>,
    player: Single<&Transform, With<Player>>,
    mut visits: ResMut<Visits>,
) {
    let at = player.translation.to_array();
    let mut wanted = tower::visits(&tower.layout, at, &visits.0);
    for volume in wanted.values_mut() {
        // Fewer steps mean fewer changes.
        *volume = (*volume * 10.0).round() / 10.0;
    }
    if wanted != visits.0 {
        visits.0.clone_from(&wanted);
        client.0.update(move |client| client.set_visits(&wanted));
    }
}

/// Makes the people match those in the tower and those on its servers.
pub fn update_people(
    mut commands: Commands,
    mut client: NonSendMut<Client>,
    tower: Res<Tower>,
    mut known: ResMut<Known>,
    mut people: Query<(&mut Person, Option<&mut Target>, Option<&Player>)>,
) {
    let engine = &mut client.0;
    // Fails only for engines that have ended.
    let state_changed = engine.state.has_changed().unwrap_or(false);
    let guests_changed = engine.guests.has_changed().unwrap_or(false);
    if !state_changed && !guests_changed && !tower.is_changed() {
        return;
    }
    let state = engine.state.borrow_and_update().clone();
    let guests = engine.guests.borrow_and_update().clone();
    for (mut person, _, player) in &mut people {
        if player.is_some() {
            let member = state.me();
            person.set_if_neq(Person {
                member,
                guest_of: None,
            });
        }
    }
    let mates = state.members.into_iter().filter_map(|(id, mut member)| {
        let place = Vec3::from_array(member.pose.take()?.position);
        Some(((None, id), member, place))
    });
    let guests = seat(&client, &tower.layout, guests);
    let present: Vec<_> = mates.chain(guests).collect();

    let keys: HashSet<_> = present.iter().map(|(key, ..)| key).collect();
    known.0.retain(|key, person| {
        let stays = keys.contains(key);
        if !stays {
            commands.entity(*person).despawn();
        }
        stays
    });
    for (key, member, place) in present {
        let latest = Person {
            member,
            guest_of: key.0.clone(),
        };
        if let Some(&entity) = known.0.get(&key) {
            if let Ok((mut person, Some(mut target), _)) = people.get_mut(entity) {
                person.set_if_neq(latest);
                target.0 = place;
            }
        } else {
            let person = commands.spawn((
                latest,
                Target(place),
                Transform::from_translation(place),
                Visibility::default(),
            ));
            known.0.insert(key, person.id());
        }
    }
}

type Present = ((Option<Destination>, String), Member, Vec3);

/// Gives guests their places, and returns those who are best seen there.
fn seat(client: &Client, layout: &Layout, guests: Vec<Guest>) -> Vec<Present> {
    let mut by_channel: BTreeMap<Destination, Vec<Guest>> = BTreeMap::new();
    for guest in guests {
        let channel = by_channel.entry(guest.destination.clone());
        channel.or_default().push(guest);
    }
    let mut seated = Vec::new();
    for (destination, mut guests) in by_channel {
        let Some((slot, room)) = tower::locate(layout, &destination) else {
            continue;
        };
        guests.sort_by_cached_key(|it| (it.member.user, it.member.handle.clone()));
        let seats = tower::seats(slot, room, guests.iter().map(|guest| &guest.member.user));
        for (guest, seat) in guests.into_iter().zip(seats) {
            seated.push((guest, seat));
        }
    }
    let places: Vec<_> = seated
        .iter()
        .map(|(guest, seat)| (guest.destination.clone(), guest.id.clone(), *seat))
        .collect();
    if !places.is_empty() {
        client.0.update(move |client| {
            for (destination, id, seat) in &places {
                client.place_guest(destination, id, *seat);
            }
        });
    }
    let nearest = seated.into_iter().filter(|(guest, _)| guest.nearest);
    nearest
        .map(|(guest, seat)| {
            let key = (Some(guest.destination), guest.id);
            (key, guest.member, Vec3::from_array(seat))
        })
        .collect()
}

fn move_people(
    time: Res<Time>,
    tower: Res<Tower>,
    mut people: Query<(&Target, &mut Transform), Without<Player>>,
) {
    let progress = 1.0 - (-CATCH_UP_RATE * time.delta_secs()).exp();
    for (target, mut transform) in &mut people {
        let mut place = transform.translation.lerp(target.0, progress);
        // Too far to have walked.
        if place.distance(target.0) > 5.0 {
            place = target.0;
        }
        if Area::of(target.0.to_array()) == Area::Lift {
            // Everyone knows this better than its passengers.
            place.y = tower.height;
        }
        if transform.translation != place {
            transform.translation = place;
        }
    }
}

/// Whether the user can hear someone, apart from their being quiet.
pub fn in_earshot(player: &Transform, person: &Transform) -> bool {
    tower::in_earshot(player.translation.to_array(), person.translation.to_array())
}
