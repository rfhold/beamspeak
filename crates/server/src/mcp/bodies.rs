//! Agents in the tower. Their requests come one by one, so the server walks
//! them to where they want to go.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use beamspeak_protocol as pb;
use beamspeak_tower::{
    Area, CHANNEL, Destination, LAYOUT, LIFT, Layout, Lift, Move, Position, Slot, beside,
    in_earshot, is_inside, lift_at, nearest_floor, route, spot, visits, walk,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{MissedTickBehavior, interval};

use super::place::{Place, describe_time};
use crate::Shared;
use crate::access::Standing;
use crate::agents::{Listening, News, listen};
use crate::connection::{Refusal, now_ms, refuse};
use crate::hub::Member;
use crate::people::Principal;
use crate::talk::check_text;

const STEP: Duration = Duration::from_millis(100);
/// In meters per second, as people do.
const SPEED: f32 = 4.5;
/// How often to look who is near.
const LOOK: Duration = Duration::from_secs(1);
/// How close to someone is close enough, and how far they may then go before
/// an agent follows.
const REACH: f32 = 1.7;
const LEASH: f32 = 2.6;
/// How long the lift stays, so that everyone gets off.
const LIFT_PAUSE: Duration = Duration::from_millis(2500);
/// How long to push against something.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long captions stay the same once someone has finished.
const SETTLED: Duration = Duration::from_millis(1500);
/// Between two notices that people came or went.
const COMINGS: Duration = Duration::from_secs(5);
/// How long an agent stays without asking for or listening to anything.
const IDLE: Duration = Duration::from_secs(10 * 60);
const MAX_HEARD: usize = 30;

#[derive(Default)]
pub struct Bodies {
    present: Mutex<HashMap<Principal, Arc<Mutex<Body>>>>,
}

pub enum Goal {
    /// On this agent's own server.
    Channel(String),
    /// On the lift, at this floor.
    Lift(usize),
    Person {
        id: String,
        name: String,
        follow: bool,
    },
}

struct Body {
    principal: Principal,
    at: Position,
    sent: Option<Position>,
    goal: Option<Goal>,
    /// Whether it is with whom it follows.
    is_there: bool,
    /// How its last walk ended.
    note: String,
    stuck: Duration,
    /// Since when the lift has been waiting.
    lift_waits: Option<Instant>,
    /// Those of its own server in earshot, and how loud it is there.
    visits: BTreeMap<Destination, f32>,
    near: BTreeSet<String>,
    told_near: Instant,
    looked: Instant,
    heard: VecDeque<Heard>,
    /// When the agent last showed interest.
    used: Instant,
    tower: Listening,
    /// Its place in the channels of `visits`.
    channels: Option<Listening>,
}

struct Heard {
    from: String,
    id: u64,
    text: String,
    spoken: bool,
    time: i64,
    changed: Instant,
    told: bool,
}

/// How things are in the tower right now.
struct Scene {
    layout: Layout,
    ride: Lift,
    age: Duration,
    /// Everyone's id, name and place.
    people: Vec<(String, String, Position)>,
}

impl Scene {
    fn new(shared: &Shared) -> Option<Self> {
        let hub = shared.hub.lock().unwrap();
        let layout = Layout::parse(&hub.object(CHANNEL, LAYOUT)?.value).ok()?;
        let lift = hub.object(CHANNEL, LIFT)?;
        let people = hub.people(CHANNEL).into_iter();
        Some(Self {
            layout,
            ride: Lift::parse(&lift.value).unwrap_or_default(),
            age: lift.changed.elapsed(),
            people: people
                .filter_map(|(id, name, at)| Some((id, name, at?)))
                .collect(),
        })
    }

    fn lift(&self) -> f32 {
        self.ride.height(&self.layout, self.age)
    }

    fn describe(&self, at: Position) -> Value {
        let floor = nearest_floor(at[1]);
        let site = Area::of(at).side();
        let site = site.and_then(|side| self.layout.site(Slot { floor, side }));
        let place = match (Area::of(at), site) {
            (Area::Lobby(_), Some(site)) => format!("#{} of {}", site.lobby, site.name),
            (Area::Corridor(_), Some(site)) => format!("the corridor of {}", site.name),
            (Area::Room(_, room), Some(site)) => match site.rooms.get(room) {
                Some(room) => format!("#{room} of {}", site.name),
                None => "nowhere".into(),
            },
            (Area::Lift, _) => "the lift".into(),
            (_, None) => "nowhere".into(),
        };
        json!({ "place": place, "floor": floor + 1 })
    }
}

/// Whether agents of this server may enter that part of the tower. Their
/// tokens are good for nowhere else.
fn is_open(shared: &Shared, layout: &Layout, slot: Slot) -> bool {
    let site = layout.site(slot);
    site.is_some_and(|site| shared.config.is_here(&site.url))
}

fn is_open_at(shared: &Shared, layout: &Layout, at: Position) -> bool {
    let floor = nearest_floor(at[1]);
    let side = Area::of(at).side();
    side.is_none_or(|side| is_open(shared, layout, Slot { floor, side }))
}

/// Where to stand in a channel of this server.
fn find_channel(shared: &Shared, layout: &Layout, name: &str) -> Option<Position> {
    let mut own = layout
        .sites()
        .filter(|(_, site)| shared.config.is_here(&site.url));
    own.find_map(|(slot, site)| {
        if site.lobby == name {
            return Some(spot(slot, None));
        }
        let room = site.rooms.iter().position(|it| it == name)?;
        Some(spot(slot, Some(room)))
    })
}

fn distance(a: Position, b: Position) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

fn not_there<T>() -> Result<T, Refusal> {
    refuse("not_in_tower", "use enter_tower first")
}

impl Bodies {
    /// The agent is still interested.
    pub fn touch(&self, principal: &Principal) {
        if let Some(body) = self.get(principal) {
            body.lock().unwrap().used = Instant::now();
        }
    }

    fn get(&self, principal: &Principal) -> Option<Arc<Mutex<Body>>> {
        self.present.lock().unwrap().get(principal).cloned()
    }

    pub fn leave(&self, principal: &Principal) {
        let body = self.present.lock().unwrap().remove(principal);
        // Only now, as that takes other locks.
        drop(body);
    }
}

/// Puts an agent on the lift, unless it is in the tower already.
pub fn enter(shared: &Arc<Shared>, member: &Member) -> Result<(), Refusal> {
    // Guests of a channel do not learn of it.
    let is_guest = shared.standing(&member.user) == Standing::Outsider;
    let Some(scene) = Scene::new(shared).filter(|_| !is_guest) else {
        return refuse("no_tower", "this server has no tower");
    };
    let principal = member.principal();
    let mut present = shared.bodies.present.lock().unwrap();
    if present.contains_key(&principal) {
        return Ok(());
    }
    let Some(mut tower) = listen(shared, member, vec![CHANNEL.into()]) else {
        return refuse("too_many_streams", "you have too many streams open");
    };
    tower.lingers = false;
    let news = tower.news.resubscribe();
    // Not all in one spot.
    let turn = tower.member().id.bytes().map(f32::from).sum::<f32>();
    let now = Instant::now();
    let mut body = Body {
        principal: principal.clone(),
        at: [turn.sin() * 1.5, scene.lift(), turn.cos() * 1.5],
        sent: None,
        goal: None,
        is_there: false,
        note: String::new(),
        stuck: Duration::ZERO,
        lift_waits: None,
        visits: BTreeMap::new(),
        near: BTreeSet::new(),
        told_near: now,
        looked: now,
        heard: VecDeque::new(),
        used: now,
        tower,
        channels: None,
    };
    body.show(shared);
    body.look(shared, &scene);
    let body = Arc::new(Mutex::new(body));
    tokio::spawn(live(Arc::clone(shared), Arc::downgrade(&body), news));
    present.insert(principal, body);
    Ok(())
}

/// Moves a body until it is gone.
async fn live(shared: Arc<Shared>, body: Weak<Mutex<Body>>, mut news: broadcast::Receiver<News>) {
    let mut steps = interval(STEP);
    steps.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let uttered = tokio::select! {
            _ = steps.tick() => None,
            news = news.recv() => match news {
                Ok(News::Uttered(event)) => Some(event),
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
        };
        let Some(body) = body.upgrade() else {
            return;
        };
        if let Some(event) = uttered {
            body.lock().unwrap().hear(&shared, &event);
            continue;
        }
        let Some(scene) = Scene::new(&shared) else {
            continue;
        };
        let (ride, id) = {
            let mut body = body.lock().unwrap();
            let is_guest = shared.standing(&body.principal.user) == Standing::Outsider;
            if body.used.elapsed() > IDLE || is_guest {
                let principal = body.principal.clone();
                drop(body);
                return shared.bodies.leave(&principal);
            }
            let ride = body.step(&shared, &scene);
            body.show(&shared);
            if body.looked.elapsed() >= LOOK {
                body.look(&shared, &scene);
            }
            body.tell_captions(&shared);
            (ride, body.tower.member().id.clone())
        };
        if let Some(ride) = ride {
            let update = pb::ObjectPublish {
                scope: CHANNEL.into(),
                name: LIFT.into(),
                value: ride.to_json().into(),
            };
            // Otherwise it tries again.
            let _ = shared.change_object(update, &id).await;
        }
    }
}

impl Body {
    /// Goes on for a moment. Returns where the lift should go.
    fn step(&mut self, shared: &Shared, scene: &Scene) -> Option<Lift> {
        let Scene {
            layout, ride, age, ..
        } = scene;
        self.lift_waits = match ride.rests(layout, *age) {
            true => self.lift_waits.or_else(|| Some(Instant::now())),
            false => None,
        };
        let next = self.next(shared, scene);
        let mut way = [0.0; 2];
        if let Move::Walk([x, z]) = next {
            let length = distance(self.at, [x, 0.0, z]);
            let part = (SPEED * STEP.as_secs_f32() / length.max(0.001)).min(1.0);
            way = [(x - self.at[0]) * part, (z - self.at[2]) * part];
        }
        let before = self.at;
        let lets_in = |slot| is_open(shared, layout, slot);
        self.at = walk(layout, lets_in, scene.lift(), before, way);
        if !is_inside(layout, self.at) {
            self.at = [0.0, scene.lift(), 0.0];
        }
        if way == [0.0; 2] || distance(before, self.at) > 0.01 {
            self.stuck = Duration::ZERO;
        } else {
            self.stuck += STEP;
            if self.stuck > PATIENCE {
                self.finish(shared, "something was in the way".into());
            }
        }
        let has_waited = self.lift_waits.is_some_and(|it| it.elapsed() > LIFT_PAUSE);
        match next {
            Move::Send(floor) if has_waited => Some(ride.sent(layout, *age, floor)),
            _ => None,
        }
    }

    /// What its goal asks for.
    fn next(&mut self, shared: &Shared, scene: &Scene) -> Move {
        let Some(goal) = &self.goal else {
            return Move::Arrived;
        };
        let (layout, lift) = (&scene.layout, scene.lift());
        let mut is_close = false;
        let to = match goal {
            Goal::Channel(name) => match find_channel(shared, layout, name) {
                Some(to) => to,
                None => {
                    let note = format!("#{name} is gone");
                    return self.finish(shared, note);
                }
            },
            Goal::Lift(floor) => lift_at(*floor, self.at),
            Goal::Person { id, name, follow } => {
                let Some(mut person) = scene.find(id) else {
                    let note = format!("{name} left the tower");
                    return self.finish(shared, note);
                };
                if !is_open_at(shared, layout, person) {
                    if *follow {
                        // They may come back.
                        return Move::Wait;
                    }
                    let note = format!("{name} went where you may not go");
                    return self.finish(shared, note);
                }
                if Area::of(person) == Area::Lift {
                    // Theirs is from a moment ago.
                    person[1] = lift;
                }
                let limit = if self.is_there { LEASH } else { REACH };
                is_close = Area::of(person) == Area::of(self.at)
                    && (person[1] - self.at[1]).abs() < 1.0
                    && distance(person, self.at) < limit;
                beside(layout, person, self.at)
            }
        };
        let next = match is_close {
            true => Move::Arrived,
            false => route(lift, scene.ride.rests(layout, scene.age), self.at, to),
        };
        if next != Move::Arrived {
            self.is_there = false;
            return next;
        }
        if let Goal::Person { follow: true, .. } = goal {
            if !self.is_there {
                self.is_there = true;
                self.tell(shared, None);
            }
            return next;
        }
        let note = format!("you arrived at {}", goal.name());
        self.finish(shared, note)
    }

    fn finish(&mut self, shared: &Shared, note: String) -> Move {
        self.goal = None;
        self.is_there = false;
        self.stuck = Duration::ZERO;
        self.note = note;
        self.tell(shared, None);
        Move::Arrived
    }

    /// Lets others see where it is.
    fn show(&mut self, shared: &Shared) {
        if self.sent == Some(self.at) {
            return;
        }
        let [x, y, z] = self.at;
        let update = pb::SpatialUpdate {
            scope: CHANNEL.into(),
            position: Some(pb::Vector3 { x, y, z }),
            // Clients turn people the way they walk.
            orientation: Some(pb::Quaternion {
                w: 1.0,
                ..Default::default()
            }),
            // Still the latest if it left and came back.
            sequence: now_ms() as u64,
            on_phone: false,
        };
        let mut hub = shared.hub.lock().unwrap();
        if hub.update_pose(&self.tower.member().id, update).is_ok() {
            self.sent = Some(self.at);
        }
    }

    /// Notices who is near, and is in the channels around it.
    fn look(&mut self, shared: &Arc<Shared>, scene: &Scene) {
        self.looked = Instant::now();
        let mut visits = visits(&scene.layout, self.at, &self.visits);
        visits.retain(|it, _| shared.config.is_here(&it.url));
        if !visits.keys().eq(self.visits.keys()) {
            let scopes: Vec<_> = visits.keys().map(|it| it.channel.clone()).collect();
            // The new ones first, so that it stays in those that are in both.
            let channels = listen(shared, self.tower.member(), scopes);
            let channels = channels.map(|mut channels| {
                channels.lingers = false;
                channels.show(self.channels.as_mut());
                channels
            });
            self.channels = channels;
        }
        self.visits = visits;
        if self.told_near.elapsed() < COMINGS {
            return;
        }
        let near = self.near(shared, scene).into_iter().map(|(name, _)| name);
        let near: BTreeSet<_> = near.collect();
        if near != self.near {
            self.near = near;
            self.told_near = Instant::now();
            self.tell(shared, None);
        }
    }

    fn audible(&self) -> impl Iterator<Item = &str> {
        let audible = self.visits.iter().filter(|(_, volume)| **volume > 0.0);
        audible.map(|(it, _)| &*it.channel)
    }

    /// Whoever can hear it, and where they are.
    fn near(&self, shared: &Shared, scene: &Scene) -> Vec<(String, Value)> {
        let mut near = Vec::new();
        for (id, name, at) in &scene.people {
            if *id != self.tower.member().id && in_earshot(self.at, *at) {
                let mut place = scene.describe(*at);
                let meters = distance(self.at, *at).hypot(self.at[1] - at[1]);
                place["meters"] = json!((f64::from(meters) * 10.0).round() / 10.0);
                near.push((name.clone(), place));
            }
        }
        near.sort_by(|(_, a), (_, b)| {
            let meters = |it: &Value| it["meters"].as_f64().unwrap_or_default();
            meters(a).total_cmp(&meters(b))
        });
        let hub = shared.hub.lock().unwrap();
        for channel in self.audible() {
            for (id, name, _) in hub.people(channel) {
                let is_in_tower = scene.people.iter().any(|it| it.1 == name);
                let is_known = is_in_tower || near.iter().any(|it| it.0 == name);
                if id != self.tower.member().id && !is_known {
                    near.push((name, json!({ "place": format!("#{channel}, not in 3D") })));
                }
            }
        }
        near
    }

    fn hear(&mut self, shared: &Shared, event: &pb::UtteranceEvent) {
        if event.spoken {
            return;
        }
        let people = shared.hub.lock().unwrap().people(&event.scope);
        let speaker = people.into_iter().find(|it| it.0 == event.participant_id);
        let Some((_, from, at)) = speaker else {
            return;
        };
        let is_audible = match event.scope == CHANNEL {
            true => at.is_some_and(|at| in_earshot(self.at, at)),
            false => self.audible().any(|it| it == event.scope),
        };
        if !is_audible {
            return;
        }
        // It comes again as captions grow, and from every channel in earshot.
        let mut heard = self.heard.iter_mut();
        let known = heard.find(|it| it.from == from && it.id == event.utterance_id);
        if let Some(known) = known {
            if known.text != event.text {
                known.text.clone_from(&event.text);
                known.changed = Instant::now();
                known.told = false;
            }
        } else {
            if self.heard.len() == MAX_HEARD {
                self.heard.pop_front();
            }
            self.heard.push_back(Heard {
                from,
                id: event.utterance_id,
                text: event.text.clone(),
                spoken: event.spoken,
                time: now_ms(),
                changed: Instant::now(),
                told: false,
            });
        }
        self.tell_captions(shared);
    }

    /// Tells the agent what people have finished saying.
    fn tell_captions(&mut self, shared: &Shared) {
        let mut news = Vec::new();
        for heard in self.heard.iter_mut().filter(|it| !it.told) {
            if !heard.spoken || heard.changed.elapsed() > SETTLED {
                heard.told = true;
                news.push(heard.describe());
            }
        }
        for heard in news {
            self.tell(shared, Some(heard));
        }
    }

    fn tell(&self, shared: &Shared, heard: Option<Value>) {
        shared.agents.tell(&self.principal, News::Nearby(heard));
    }

    fn describe(&self, shared: &Shared, scene: &Scene) -> Value {
        let doing = match &self.goal {
            None => "standing".into(),
            Some(goal @ Goal::Person { follow: true, .. }) => format!("following {}", goal.name()),
            Some(goal) => format!("walking to {}", goal.name()),
        };
        let mut you = scene.describe(self.at);
        you["doing"] = doing.into();
        if !self.note.is_empty() {
            you["last"] = self.note.clone().into();
        }
        let near = self.near(shared, scene).into_iter().map(|(name, mut it)| {
            it["who"] = name.into();
            it
        });
        json!({
            "uri": Place::Surroundings.uri(),
            "in_tower": true,
            "you": you,
            "in_earshot": near.collect::<Vec<_>>(),
            "heard": self.heard.iter().map(Heard::describe).collect::<Vec<_>>(),
        })
    }
}

impl Scene {
    fn find(&self, id: &str) -> Option<Position> {
        let person = self.people.iter().find(|it| it.0 == id)?;
        Some(person.2)
    }
}

impl Goal {
    fn name(&self) -> String {
        match self {
            Self::Channel(name) => format!("#{name}"),
            Self::Lift(floor) => format!("the lift on floor {}", floor + 1),
            Self::Person { name, .. } => name.clone(),
        }
    }
}

impl Heard {
    fn describe(&self) -> Value {
        json!({
            "from": self.from,
            "text": self.text,
            "spoken": self.spoken,
            "time": describe_time(self.time),
        })
    }
}

/// What is around an agent.
pub fn surroundings(shared: &Shared, principal: &Principal) -> Value {
    let body = shared.bodies.get(principal);
    match (body, Scene::new(shared)) {
        (Some(body), Some(scene)) => body.lock().unwrap().describe(shared, &scene),
        _ => json!({ "uri": Place::Surroundings.uri(), "in_tower": false }),
    }
}

/// The whole tower, if there is one.
pub fn tower(shared: &Shared) -> Option<Value> {
    let scene = Scene::new(shared)?;
    let hub = shared.hub.lock().unwrap();
    let layout = &scene.layout;
    let mut floors: Vec<_> = (1..=layout.floors.len())
        .map(|floor| json!({ "floor": floor, "servers": [] }))
        .collect();
    for (slot, site) in layout.sites() {
        let is_open = is_open(shared, layout, slot);
        let channels = site.channels().map(|channel| {
            let mut description = json!({ "channel": format!("#{channel}") });
            if is_open {
                let present = hub.people(channel).into_iter().map(|(_, name, _)| name);
                let present: BTreeSet<_> = present.collect();
                description["present"] = json!(present);
            }
            description
        });
        let site = json!({
            "name": site.name,
            "you_may_enter": is_open,
            "channels": channels.collect::<Vec<_>>(),
        });
        if let Some(servers) = floors[slot.floor]["servers"].as_array_mut() {
            servers.push(site);
        }
    }
    let people = scene.people.iter().map(|(_, name, at)| {
        let mut place = scene.describe(*at);
        place["who"] = name.clone().into();
        place
    });
    Some(json!({
        "floors": floors,
        "lift": { "floor": nearest_floor(scene.lift()) + 1 },
        "in_3d": people.collect::<Vec<_>>(),
    }))
}

/// Has an agent walk to a channel, to someone, or to the lift. That takes a
/// while, and this does not wait.
pub fn go(
    shared: &Shared,
    principal: &Principal,
    to: &str,
    floor: Option<u64>,
    follow: bool,
) -> Result<Value, Refusal> {
    let (Some(body), Some(scene)) = (shared.bodies.get(principal), Scene::new(shared)) else {
        return not_there();
    };
    let mut body = body.lock().unwrap();
    let layout = &scene.layout;
    let is_person = to.starts_with('@');
    if follow && !is_person {
        return refuse("invalid", "only people can be followed");
    }
    if floor.is_some() && to != "lift" {
        return refuse("invalid", "floor is only for the lift");
    }
    let goal = if to == "lift" {
        let here = nearest_floor(body.at[1]) as u64 + 1;
        let floor = floor.unwrap_or(here);
        if !(1..=layout.floors.len() as u64).contains(&floor) {
            let message = format!("floors go from 1 to {}", layout.floors.len());
            return refuse("invalid", message);
        }
        Goal::Lift(floor as usize - 1)
    } else if is_person {
        let others = scene
            .people
            .iter()
            .filter(|it| it.0 != body.tower.member().id);
        let mut others = others.filter(|it| it.1.eq_ignore_ascii_case(to));
        if let Some((id, name, at)) = others.next() {
            if !follow && !is_open_at(shared, layout, *at) {
                let place = scene.describe(*at);
                let place = place["place"].as_str().unwrap_or_default();
                let message = format!("{name} is in {place}, where you may not go");
                return refuse("not_allowed", message);
            }
            let (id, name) = (id.clone(), name.clone());
            Goal::Person { id, name, follow }
        } else {
            let hub = shared.hub.lock().unwrap();
            let own = layout.sites();
            let own = own.filter(|(_, site)| shared.config.is_here(&site.url));
            let mut channels = own.flat_map(|(_, site)| site.channels());
            let is_in = |channel: &&String| {
                let people = hub.people(channel);
                people.iter().any(|it| it.1.eq_ignore_ascii_case(to))
            };
            match channels.find(is_in) {
                // Clients show them there, without saying where.
                Some(channel) if !follow => Goal::Channel(channel.into()),
                _ => return refuse("not_found", format!("{to} is not in the tower")),
            }
        }
    } else {
        let name = to.strip_prefix('#').unwrap_or(to);
        if find_channel(shared, layout, name).is_none() {
            let message = format!("there is no #{name} that you may enter");
            return refuse("not_found", message);
        }
        Goal::Channel(name.into())
    };
    body.goal = Some(goal);
    body.is_there = false;
    body.stuck = Duration::ZERO;
    body.note.clear();
    Ok(body.describe(shared, &scene))
}

pub fn stop(shared: &Shared, principal: &Principal) -> Result<(), Refusal> {
    let Some(body) = shared.bodies.get(principal) else {
        return not_there();
    };
    let mut body = body.lock().unwrap();
    body.goal = None;
    body.is_there = false;
    body.note.clear();
    Ok(())
}

/// Says something to whoever is near, and returns who that is.
pub fn say(shared: &Shared, principal: &Principal, text: &str) -> Result<Vec<String>, Refusal> {
    check_text(text)?;
    shared.config.check_words(text)?;
    let (Some(body), Some(scene)) = (shared.bodies.get(principal), Scene::new(shared)) else {
        return not_there();
    };
    let body = body.lock().unwrap();
    let near = body.near(shared, &scene).into_iter().map(|(name, _)| name);
    let near = near.collect();
    let utterance_id = now_ms() as u64;
    let range = shared.config.range();
    let mut hub = shared.hub.lock().unwrap();
    for scope in [CHANNEL].into_iter().chain(body.audible()) {
        let utterance = pb::UtterancePublish {
            scope: scope.into(),
            utterance_id,
            text: text.into(),
            spoken: false,
            caption: None,
        };
        hub.utter(utterance, &body.tower.member().id, range)?;
    }
    Ok(near)
}
