//! A native scene in tower meters. X points right, Y up, Z toward the camera.

use std::collections::BTreeMap;
use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use beamspeak_core::{Client, Destination, Guest, Member, Object, State, Status, hex, name_hue};
use beamspeak_native::{Engine, Remote};
use beamspeak_tower::{
    self as world, Area, BACK, CHANNEL, DOOR_WIDTH, FRONT, LIFT_EDGE, LOBBY_EDGE, Layout, Lift,
    Position, ROOM_WIDTH, Side, Slot, TABLE_RADIUS, floor_height, nearest_floor,
};
use beamspeak_voice::proximity::Pose;
use tokio::sync::watch;

use super::{Order, Phone, Worker};
use crate::ShareId;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct TowerPoint {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl From<Position> for TowerPoint {
    fn from([x, y, z]: Position) -> Self {
        Self { x, y, z }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum TowerShape {
    Box,
    Cylinder,
    Sphere,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TowerPart {
    pub shape: TowerShape,
    pub center: TowerPoint,
    /// Full extents; cylinders stand on the Y axis.
    pub size: TowerPoint,
    /// Opaque sRGB, 0xRRGGBB.
    pub rgb: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TowerLabel {
    pub at: TowerPoint,
    pub text: String,
    pub rgb: u32,
    /// Room labels double as destinations for `walk_to_room`.
    pub server: String,
    pub channel: String,
    /// A person to contact, if any.
    pub user: String,
    pub speaking: bool,
    pub muted: bool,
    pub audible: bool,
    /// For `Phone::picture` and the existing watch controls.
    pub share: Option<ShareId>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TowerFrame {
    pub eye: TowerPoint,
    pub focus: TowerPoint,
    pub vertical_fov_degrees: f32,
    pub parts: Vec<TowerPart>,
    pub labels: Vec<TowerLabel>,
    /// Floors are numbered from zero. Zero floors means no layout yet.
    pub floors: u32,
    pub floor: u32,
    pub destination: u32,
    pub on_lift: bool,
    pub moving: bool,
    pub here: String,
    pub server: String,
    pub channel: String,
    pub problem: String,
}

#[uniffi::export]
impl Phone {
    /// Explicitly announces a position. Voice still requires a separate action.
    pub fn set_tower(&self, on: bool) {
        self.order(Order::Tower(on));
    }

    /// Mark the avatar while native panels cover the world.
    pub fn tower_panel(&self, open: bool) {
        self.order(Order::Panel(open));
    }

    /// Ephemeral speech bubbles in earshot, separate from kept chat.
    pub fn say_nearby(&self, text: String) {
        if let Some(tower) = self.shared.lock().unwrap().tower.as_ref()
            && tower.active()
            && !text.trim().is_empty()
        {
            tower.update(move |client| client.utter(text.trim()));
        }
    }

    /// Poll only while displaying the tower. Push is measured in stick radii,
    /// with screen down positive. Distance is in meters (default 19).
    pub fn tower_frame(&self, right: f32, down: f32, distance: f32) -> Option<TowerFrame> {
        let mut shared = self.shared.lock().unwrap();
        let tower = shared.tower.as_mut()?;
        if !tower.active() {
            return None;
        }
        let before = tower.at;
        let frame = tower.frame([right, down], distance);
        if before != tower.at
            && tower
                .state
                .borrow()
                .members
                .values()
                .any(|it| it.remark.is_some())
        {
            self.order(Order::Refresh);
        }
        Some(frame)
    }

    /// Call the lift to the current floor or choose a destination while aboard.
    pub fn send_lift(&self, floor: u32) {
        if let Some(tower) = self.shared.lock().unwrap().tower.as_mut()
            && tower.active()
        {
            tower.target = None;
            tower.send(floor as usize);
        }
    }

    /// An empty channel cancels. Pushing the stick also cancels.
    pub fn walk_to_room(&self, server: String, channel: String) {
        if let Some(tower) = self.shared.lock().unwrap().tower.as_mut()
            && tower.active()
        {
            let destination = Destination {
                url: server,
                channel,
            };
            tower.target = world::locate(&tower.layout, &destination).map(|_| destination);
        }
    }
}

impl Worker {
    pub(super) fn panel(&mut self, open: bool) {
        let mut shared = self.shared.lock().unwrap();
        let Some(tower) = shared.tower.as_mut().filter(|t| t.active()) else {
            return;
        };
        tower.covered = open;
        tower.target = None;
        let attentive = self.attentive;
        self.update(move |client| {
            if !open {
                client.set_attentive(false);
                client.close_direct();
            } else {
                client.set_attentive(attentive);
            }
            client.set_on_phone(open);
        });
    }

    /// While in the tower, read home channels through the phone session.
    /// A different server needs the main session and ends the visit.
    pub(super) fn show_channel(&mut self, server: String, channel: String) {
        let active = self
            .shared
            .lock()
            .unwrap()
            .tower
            .as_ref()
            .is_some_and(Tower::active);
        if active && (server.is_empty() || server == self.home) {
            self.at_home = false;
            self.update(move |client| {
                client.close_direct();
                if !channel.is_empty() && channel != CHANNEL {
                    client.show_channel(&channel);
                }
            });
            return;
        }
        if active {
            self.tower_mode(false);
        }
        if !server.is_empty() {
            self.at_home = false;
        }
        self.update(move |client| {
            client.close_direct();
            if !server.is_empty() && client.state().server != server {
                client.show(&server, &channel);
            }
            client.join(&channel);
        });
    }

    pub(super) fn tower_mode(&mut self, on: bool) {
        let mut shared = self.shared.lock().unwrap();
        let Some(tower) = shared.tower.as_mut() else {
            return;
        };
        if on && tower.available() && !tower.active() {
            tower.start(self.at_home);
            self.at_home = false;
        } else if !on && let Some(previous) = tower.previous.take() {
            self.at_home = previous.at_home;
            tower.stop(previous, self.attentive);
        }
    }
}

struct Reading {
    at_home: bool,
    server: String,
    channel: String,
    direct: Option<String>,
}

type Places = Vec<(Destination, String, Position)>;
type Access = BTreeMap<String, Status>;

pub(super) struct Tower {
    remote: Remote,
    state: watch::Receiver<State>,
    phone: watch::Receiver<Option<State>>,
    guests: watch::Receiver<Vec<Guest>>,
    access: watch::Receiver<Access>,
    home: String,
    previous: Option<Reading>,
    pub(super) covered: bool,
    layout: Layout,
    lift: Lift,
    received: Instant,
    age: Duration,
    last: Instant,
    pub(super) at: Position,
    target: Option<Destination>,
    sent: Option<(Position, Option<String>)>,
    visits: BTreeMap<Destination, f32>,
    places: Places,
    requested: Option<Instant>,
}

impl Tower {
    pub(super) fn new(engine: &Engine, home: &str) -> Self {
        let now = Instant::now();
        Self {
            remote: engine.remote(),
            state: engine.state.clone(),
            phone: engine.phone.clone(),
            guests: engine.guests.clone(),
            access: engine.access.clone(),
            home: home.into(),
            previous: None,
            covered: false,
            layout: Layout::default(),
            lift: Lift::default(),
            received: now,
            age: Duration::ZERO,
            last: now,
            at: [0.0; 3],
            target: None,
            sent: None,
            visits: BTreeMap::new(),
            places: Vec::new(),
            requested: None,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.previous.is_some()
    }

    pub(super) fn available(&self) -> bool {
        let state = self.state.borrow();
        state.server == self.home
            && state.is_online()
            && state.is_admitted()
            && !state.is_guest
            && !self.layout.floors.is_empty()
    }

    pub(super) fn observe(&mut self, object: &Object) {
        if object.scope != CHANNEL {
            return;
        }
        match object.name.as_str() {
            world::LAYOUT => {
                if let Ok(layout) = Layout::parse(&object.value) {
                    self.layout = layout;
                }
            }
            world::LIFT => {
                if let Some(lift) = Lift::parse(&object.value) {
                    self.received = Instant::now();
                    self.age = object.age;
                    self.lift = lift;
                    self.requested = None;
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, at_home: bool) {
        self.covered = false;
        let state = self.state.borrow();
        self.previous = Some(Reading {
            at_home,
            server: state.server.clone(),
            channel: state.channel.clone(),
            direct: self.phone.borrow().as_ref().map(|it| it.channel.clone()),
        });
        let turn = name_hue(&state.name) * TAU;
        self.at = [turn.sin() * 2.4, self.height(), turn.cos() * 2.4 - 0.8];
        self.target = None;
        self.sent = None;
        self.visits.clear();
        self.places.clear();
        self.last = Instant::now();
        let home = self.home.clone();
        self.remote.update(move |client| {
            client.set_attentive(false);
            switch_mode(client, &home, true);
            client.join(CHANNEL);
        });
    }

    fn stop(&self, previous: Reading, attentive: bool) {
        let home = self.home.clone();
        self.remote.update(move |client| {
            switch_mode(client, &home, false);
            client.show(&previous.server, &previous.channel);
            client.join(&previous.channel);
            if let Some(scope) = previous.direct {
                client.show_direct(&scope);
            }
            client.set_attentive(attentive);
        });
    }

    fn age(&self) -> Duration {
        self.age.saturating_add(self.received.elapsed())
    }

    fn height(&self) -> f32 {
        self.lift.height(&self.layout, self.age())
    }

    fn send(&mut self, floor: usize) {
        if floor >= self.layout.floors.len()
            || floor == self.lift.to
            || (Area::of(self.at) != Area::Lift && floor != nearest_floor(self.at[1]))
            || self
                .requested
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.requested = Some(Instant::now());
        let lift = self.lift.sent(&self.layout, self.age(), floor);
        self.update(move |client| client.set_object(CHANNEL, world::LIFT, lift.to_json()));
    }

    fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        let home = self.home.clone();
        self.remote.update(move |client| {
            if in_tower(client.state(), &home) {
                change(client);
            }
        });
    }

    fn advance(&mut self, push: [f32; 2], height: f32, access: &Access) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.05);
        self.last = now;
        if self.covered {
            self.target = None;
            self.at = walk(&self.layout, access, self.at, height, [0.0; 2]);
            return;
        }
        let mut step = stick(push, dt);
        if step != [0.0; 2] {
            self.target = None;
        }
        if let Some(target) = &self.target {
            let destination = world::locate(&self.layout, target);
            let blocked = matches!(
                access.get(&target.url),
                Some(Status::Refused(_) | Status::SignIn(_))
            );
            if let Some((slot, room)) = destination.filter(|_| !blocked) {
                let rests = self.lift.rests(&self.layout, self.age());
                match world::route(height, rests, self.at, world::spot(slot, room)) {
                    world::Move::Walk([x, z]) => {
                        let dx = x - self.at[0];
                        let dz = z - self.at[2];
                        let scale = (4.5 * dt / dx.hypot(dz).max(0.001)).min(1.0);
                        step = [dx * scale, dz * scale];
                    }
                    world::Move::Send(floor) => self.send(floor),
                    world::Move::Wait => {}
                    world::Move::Arrived => self.target = None,
                }
            } else {
                self.target = None;
            }
        }
        self.at = walk(&self.layout, access, self.at, height, step);
    }

    fn publish(&mut self, server: Option<String>, places: Places) {
        let at = self.at;
        let mut visits = world::visits(&self.layout, at, &self.visits);
        for volume in visits.values_mut() {
            *volume = (*volume * 10.0).round() / 10.0;
        }
        let moved = self.sent.as_ref() != Some(&(at, server.clone()));
        let changed = visits != self.visits;
        let seated = changed || places != self.places;
        if !moved && !seated {
            return;
        }
        self.sent = Some((at, server.clone()));
        self.visits.clone_from(&visits);
        self.places.clone_from(&places);
        self.update(move |client| {
            if moved {
                client.set_pose(Pose::at(at));
                client.enter(server.as_deref());
            }
            if changed {
                client.set_visits(&visits);
            }
            if seated {
                for (destination, id, seat) in places {
                    client.place_guest(&destination, &id, seat);
                }
            }
        });
    }

    fn frame(&mut self, push: [f32; 2], distance: f32) -> TowerFrame {
        let height = self.height();
        let access = self.access.borrow().clone();
        let ready = {
            let state = self.state.borrow();
            state.is_online() && in_tower(&state, &self.home) && !self.layout.floors.is_empty()
        };
        if ready {
            self.advance(push, height, &access);
        }
        let mut frame = TowerFrame::scene(self.at, &self.layout, &access, height, distance);
        frame.destination = self.lift.to.min(self.layout.floors.len().saturating_sub(1)) as u32;
        frame.moving = !self.lift.rests(&self.layout, self.age());
        if !ready {
            self.sent = None;
            let state = self.state.borrow();
            frame.problem = match &state.status {
                Status::Refused(reason) | Status::Offline(reason) => reason.clone(),
                Status::SignIn(_) => "Sign in to enter the tower".into(),
                Status::Online if in_tower(&state, &self.home) => {
                    "Waiting for a tower layout".into()
                }
                _ => "Connecting to the tower".into(),
            };
            return frame;
        }
        let places = frame.seat(&self.layout, &self.guests.borrow(), self.at);
        let server = (!frame.server.is_empty()).then(|| frame.server.clone());
        self.publish(server, places);
        let state = self.state.borrow();
        frame.people(&state, self.at, height);
        frame
    }
}

fn switch_mode(client: &mut Client, home: &str, spatial: bool) {
    if spatial && let Some(call) = client.call() {
        // Once spatial, stop_share addresses the tower instead of the call.
        let places: Vec<_> = call.sharing().filter_map(|share| share.place).collect();
        for place in places {
            client.stop_share(place);
        }
    }
    client.show(home, "");
    leave_spatial(client);
    if spatial {
        client.set_hearing(Some(world::HEARING));
    }
}

fn leave_spatial(client: &mut Client) {
    if client.call().is_none() {
        client.set_voice(false);
    }
    client.set_visits(&BTreeMap::new());
    client.enter(None);
    client.set_on_phone(false);
    // Even when quietly reading #tower, unsubscribe to withdraw the old pose.
    client.join("");
    client.set_hearing(None);
}

fn in_tower(state: &State, home: &str) -> bool {
    state.server == home && state.channel == CHANNEL
}

fn stick([x, z]: [f32; 2], dt: f32) -> [f32; 2] {
    let length = x.hypot(z);
    if !length.is_finite() {
        return [0.0; 2];
    }
    let speed = if length > 1.4 { 9.0 } else { 4.5 };
    let scale = speed * dt / length.max(1.0);
    [x * scale, z * scale]
}

fn walk(layout: &Layout, access: &Access, at: Position, lift: f32, step: [f32; 2]) -> Position {
    let status = |slot| layout.site(slot).and_then(|site| access.get(&site.url));
    let here = Area::of(at).side().and_then(|side| {
        status(Slot {
            floor: nearest_floor(at[1]),
            side,
        })
    });
    if !world::is_inside(layout, at) || matches!(here, Some(Status::Refused(_) | Status::SignIn(_)))
    {
        return [0.0, lift, 0.0];
    }
    world::walk(
        layout,
        |slot| status(slot) == Some(&Status::Online),
        lift,
        at,
        step,
    )
}

const LIGHT: u32 = 0xe4edf7;
const LIFT: u32 = 0xffc96e;
const LIVE: u32 = 0x59eeaa;
const BARRIER: u32 = 0xff675e;
const WALL: u32 = 0x485366;

fn accent(name: &str) -> u32 {
    let colors = [0x68cbd8, 0xe896b3, 0xb9a2ff, 0x9cda96, 0xf6af7b, 0x8fbaff];
    colors[(name_hue(name) * colors.len() as f32) as usize % colors.len()]
}

impl TowerFrame {
    fn scene(at: Position, layout: &Layout, access: &Access, lift: f32, distance: f32) -> Self {
        let [x, y, _] = at;
        let distance = if distance.is_finite() {
            distance.clamp(9.0, 70.0)
        } else {
            19.0
        };
        let floor = nearest_floor(y);
        let area = Area::of(at);
        let mut frame = Self {
            eye: [x, y + 2.6 + distance * 0.17, distance].into(),
            focus: [x, y + 2.6, 0.0].into(),
            vertical_fov_degrees: 42.0,
            parts: Vec::new(),
            labels: Vec::new(),
            floors: layout.floors.len() as u32,
            floor: floor as u32,
            destination: 0,
            on_lift: area == Area::Lift,
            moving: false,
            here: "Lift".into(),
            server: String::new(),
            channel: String::new(),
            problem: String::new(),
        };
        let depth = FRONT - BACK;
        let center = (BACK + FRONT) * 0.5;
        frame.block(
            [0.0, lift - 0.16, center],
            [LIFT_EDGE * 2.0, 0.32, depth],
            0x425262,
        );
        frame.block(
            [0.0, lift - 0.08, FRONT],
            [LIFT_EDGE * 2.0, 0.12, 0.07],
            LIFT,
        );
        frame.label([0.0, lift + 3.8, BACK], "Lift", LIFT);
        for side in Side::BOTH {
            let sign = side.sign();
            let slot = Slot { floor, side };
            let Some(site) = layout.site(slot) else {
                continue;
            };
            let tint = accent(&site.name);
            let end = world::site_end(site.rooms.len());
            let width = end - LIFT_EDGE;
            let mid = sign * (LIFT_EDGE + width * 0.5);
            let h = floor_height(floor);
            frame.block([mid, h - 0.15, center], [width, 0.3, depth], 0x303b4a);
            frame.block([mid, h + 2.15, BACK], [width, 4.3, 0.12], 0x252d3c);
            frame.block([mid, h + 4.3, BACK], [width, 0.1, 0.18], tint);
            frame.block([sign * end, h + 1.0, center], [0.12, 2.0, depth], WALL);
            let status = access.get(&site.url);
            if status != Some(&Status::Online) || Lift::floor_at(lift) != Some(floor) {
                let color = if status == Some(&Status::Online) {
                    LIFT
                } else {
                    BARRIER
                };
                frame.block(
                    [sign * LIFT_EDGE, h + 0.55, center],
                    [0.09, 0.09, depth],
                    color,
                );
                let message = match status {
                    Some(Status::Online) => "Call lift",
                    Some(Status::SignIn(_)) => "Sign in",
                    Some(Status::Refused(_) | Status::Offline(_)) => "Unavailable",
                    _ => "Connecting",
                };
                frame.label([sign * LIFT_EDGE, h + 1.15, FRONT], message, color);
            }
            let lobby = world::middle(slot, None)[0];
            frame.block([lobby, h + 0.37, -5.4], [5.6, 0.74, 1.0], tint);
            frame.block([lobby, h + 0.9, -5.8], [5.6, 0.65, 0.25], tint);
            for (index, channel) in site.channels().enumerate() {
                let room = index.checked_sub(1);
                let [cx, _, cz] = world::middle(slot, room);
                if let Some(room) = room {
                    let inner = sign * (LOBBY_EDGE + room as f32 * ROOM_WIDTH);
                    frame.block([inner, h + 1.5, BACK * 0.5], [0.12, 3.0, -BACK], WALL);
                    let panel = (ROOM_WIDTH - DOOR_WIDTH) * 0.5;
                    for side in [-1.0, 1.0] {
                        let dx = side * (panel + DOOR_WIDTH) * 0.5;
                        frame.block([cx + dx, h + 0.4, 0.0], [panel, 0.8, 0.12], WALL);
                        frame.block(
                            [cx + side * DOOR_WIDTH * 0.5, h + 1.2, 0.0],
                            [0.08, 2.4, 0.08],
                            tint,
                        );
                    }
                }
                frame.part(
                    TowerShape::Cylinder,
                    [cx, h + 0.4, cz],
                    [0.35, 0.8, 0.35],
                    WALL,
                );
                let diameter = TABLE_RADIUS * 2.0;
                frame.part(
                    TowerShape::Cylinder,
                    [cx, h + 0.84, cz],
                    [diameter, 0.12, diameter],
                    tint,
                );
                let name = if room.is_some() {
                    format!("#{channel}")
                } else {
                    format!("{} · #{channel}", site.name)
                };
                let label = frame.label([cx, h + 3.65, BACK + 0.15], &name, tint);
                label.server.clone_from(&site.url);
                label.channel.clone_from(channel);
                let current = match area {
                    Area::Room(_, n) => Some(n),
                    _ => None,
                };
                if area.side() == Some(side) && current == room {
                    frame.here = name;
                    frame.server.clone_from(&site.url);
                    frame.channel.clone_from(channel);
                }
            }
        }
        frame
    }

    fn block(&mut self, center: Position, size: Position, rgb: u32) {
        self.part(TowerShape::Box, center, size, rgb);
    }

    fn part(&mut self, shape: TowerShape, center: Position, size: Position, rgb: u32) {
        self.parts.push(TowerPart {
            shape,
            center: center.into(),
            size: size.into(),
            rgb,
        });
    }

    fn label(&mut self, at: Position, text: &str, rgb: u32) -> &mut TowerLabel {
        self.labels.push(TowerLabel {
            at: at.into(),
            text: text.into(),
            rgb,
            server: String::new(),
            channel: String::new(),
            user: String::new(),
            speaking: false,
            muted: false,
            audible: false,
            share: None,
        });
        self.labels.last_mut().unwrap()
    }

    fn seat(&mut self, layout: &Layout, guests: &[Guest], at: Position) -> Places {
        let mut groups = BTreeMap::<&Destination, Vec<&Guest>>::new();
        for guest in guests {
            groups.entry(&guest.destination).or_default().push(guest);
        }
        let mut places = Vec::new();
        for (destination, mut group) in groups {
            let Some((slot, room)) = world::locate(layout, destination) else {
                continue;
            };
            group.sort_by_key(|guest| (guest.member.user, &guest.member.handle));
            let seats = world::seats(slot, room, group.iter().map(|guest| &guest.member.user));
            for (guest, seat) in group.into_iter().zip(seats) {
                places.push((destination.clone(), guest.id.clone(), seat));
                if guest.nearest {
                    self.person(&guest.member, seat, at, false);
                }
            }
        }
        places
    }

    fn people(&mut self, state: &State, at: Position, lift: f32) {
        self.person(&state.me(), at, at, true);
        for member in state.members.values() {
            if let Some(pose) = member.pose {
                let mut pos = pose.position;
                if Area::of(pos) == Area::Lift {
                    pos[1] = lift;
                }
                self.person(member, pos, at, false);
            }
        }
        if state.in_voice {
            for (share, member) in state.shown() {
                if let Some(pose) = member.pose {
                    let [x, y, z] = pose.position;
                    if nearest_floor(y) == self.floor as usize {
                        let label = self.label([x, y + 3.25, z], &state.share_title(share), LIGHT);
                        label.share = Some(ShareId::Other {
                            number: share.number,
                        });
                    }
                }
            }
        }
    }

    fn person(&mut self, member: &Member, pos: Position, at: Position, own: bool) {
        let [x, y, z] = pos;
        if member.blocked || nearest_floor(y) != self.floor as usize {
            return;
        }
        let audible = own || world::in_earshot(at, pos);
        let speaking = audible && member.speaking;
        let tint = if own { LIFT } else { accent(&member.name) };
        self.part(
            TowerShape::Cylinder,
            [x, y + 0.56, z],
            [0.63, 1.12, 0.63],
            tint,
        );
        self.part(TowerShape::Sphere, [x, y + 1.47, z], [0.65; 3], LIGHT);
        if speaking || own {
            self.part(
                TowerShape::Cylinder,
                [x, y + 0.025, z],
                [1.05, 0.05, 1.05],
                if speaking { LIVE } else { LIFT },
            );
        }
        let name = if own { "You" } else { &member.name };
        let label = self.label([x, y + 2.05, z], name, if speaking { LIVE } else { tint });
        if !own && member.user != [0; 32] {
            label.user = hex(&member.user);
        }
        label.speaking = speaking;
        label.muted = member.in_voice && member.muted;
        label.audible = audible && member.in_voice && !member.muted;
        if audible && let Some(remark) = &member.remark {
            self.label([x, y + 2.65, z], &remark.text, LIGHT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout::parse(br#"{"floors":[{"right":{"name":"East","url":"wss://east.test","rooms":["one","two"]}},{}]}"#).unwrap()
    }

    #[test]
    fn quiet_panel_preserves_the_tower_and_exit_clears_visits_and_voice() {
        let home = "wss://east.test";
        let mut client = Client::new(beamspeak_core::Identity::from_seed([7; 32]), home, None);
        client.join("one");
        switch_mode(&mut client, home, true);
        client.join(CHANNEL);
        client.set_pose(Pose::at([0.0; 3]));
        client.set_visits(&world::visits(&layout(), [0.0; 3], &BTreeMap::new()));
        assert!(!client.access().is_empty());
        assert!(!client.is_talking());
        client.set_voice(true);
        client.show_channel("two");
        assert_eq!(client.phone().unwrap().channel, "two");
        assert!(in_tower(client.state(), home));
        assert!(client.is_talking());
        switch_mode(&mut client, home, false);
        client.join("one");
        assert_eq!(client.state().channel, "one");
        assert!(client.phone().is_none());
        assert!(client.access().is_empty());
        assert!(!client.is_talking());
    }

    #[test]
    fn walking_requires_access_and_revocation_returns_to_platform() {
        let layout = layout();
        let mut access = Access::new();
        let edge = [3.6, 0.0, 1.0];
        assert_eq!(walk(&layout, &access, edge, 0.0, [0.45, 0.0]), edge);
        access.insert("wss://east.test".into(), Status::Online);
        let lobby = walk(&layout, &access, edge, 0.0, [0.45, 0.0]);
        assert_eq!(Area::of(lobby), Area::Lobby(Side::Right));
        access.insert("wss://east.test".into(), Status::Refused("closed".into()));
        assert_eq!(
            walk(&layout, &access, lobby, 5.0, [0.0; 2]),
            [0.0, 5.0, 0.0]
        );
    }

    #[test]
    fn stick_is_analog_with_bounded_run_and_no_invalid_steps() {
        assert_eq!(stick([0.5, 0.0], 0.05), [4.5 * 0.025, 0.0]);
        assert_eq!(stick([0.0, -2.0], 0.05), [0.0, -9.0 * 0.05]);
        assert_eq!(stick([f32::NAN, 1.0], 0.05), [0.0; 2]);
    }

    #[test]
    fn scene_matches_collision_map_and_hides_blocked_people() {
        let layout = layout();
        let at = world::spot(
            Slot {
                floor: 0,
                side: Side::Right,
            },
            Some(1),
        );
        let mut frame = TowerFrame::scene(at, &layout, &Access::new(), 0.0, f32::NAN);
        assert_eq!(frame.channel, "two");
        assert_eq!(frame.eye.z, 19.0);
        assert_eq!(
            frame
                .labels
                .iter()
                .filter(|label| !label.channel.is_empty())
                .count(),
            3
        );
        assert!(frame.parts.iter().any(|part| part.rgb == BARRIER));
        let count = frame.labels.len();
        let blocked = Member {
            blocked: true,
            ..Member::default()
        };
        frame.person(&blocked, at, at, false);
        assert_eq!(frame.labels.len(), count);
    }
}
