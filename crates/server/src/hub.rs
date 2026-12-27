//! Who is in which scope, and passing messages among them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message};
use beamspeak_relay::{Place, PlayerId};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as Frame;

use crate::connection::{Refusal, refuse};
use crate::people::Principal;

const OUTBOX_CAPACITY: usize = 1024;
const TUNNEL_CAPACITY: usize = 64;

/// Messages that are sent together.
pub type Batch = Vec<Frame>;

/// Messages on their way to one client. A client that stops reading gets
/// disconnected rather than filling the server's memory.
#[derive(Clone)]
pub struct Outbox {
    queue: mpsc::Sender<Batch>,
    /// From other servers, which have to wait if there are too many.
    tunnels: mpsc::Sender<Batch>,
    overflow: Arc<Notify>,
}

/// The other end of an [`Outbox`].
pub struct Queues {
    pub main: mpsc::Receiver<Batch>,
    pub tunnels: mpsc::Receiver<Batch>,
}

impl Outbox {
    pub fn new() -> (Self, Queues) {
        let (queue, main) = mpsc::channel(OUTBOX_CAPACITY);
        let (tunnels, from_tunnels) = mpsc::channel(TUNNEL_CAPACITY);
        let outbox = Self {
            queue,
            tunnels,
            overflow: Arc::default(),
        };
        let tunnels = from_tunnels;
        (outbox, Queues { main, tunnels })
    }

    /// Notified once the client has fallen too far behind.
    pub fn overflow(&self) -> Arc<Notify> {
        Arc::clone(&self.overflow)
    }

    pub fn send(&self, request_id: u64, body: Body) {
        self.push(encode(request_id, body));
    }

    /// For what comes from another server. Waits for room instead of giving up
    /// on the client.
    pub async fn send_patiently(&self, body: Body) {
        // Fails only if the client is gone.
        let _ = self.tunnels.send(vec![encode(0, body)]).await;
    }

    fn push(&self, frame: Frame) {
        self.push_all(vec![frame]);
    }

    fn push_all(&self, batch: Batch) {
        if let Err(TrySendError::Full(_)) = self.queue.try_send(batch) {
            self.overflow.notify_one();
        }
    }
}

pub fn encode(request_id: u64, body: Body) -> Frame {
    let bytes = Envelope::new(request_id, body).encode_to_vec();
    Frame::Binary(bytes.into())
}

/// A client's place in one scope.
#[derive(Clone)]
pub struct Member {
    pub id: String,
    pub outbox: Outbox,
    /// Their account, or else their key.
    pub user: [u8; 32],
    /// What others can mention them by. Empty for none.
    pub handle: String,
    /// If this is an agent of the user, its name in lower case.
    pub agent: Option<String>,
    /// The relay's number for them.
    pub voice_id: PlayerId,
    voice_key: Option<pb::VoiceKey>,
    /// What others should call them. May be empty.
    pub alias: String,
    stream_id: Option<String>,
    /// How loud others should play them.
    volume: Option<f32>,
    muted: bool,
    pose: Option<pb::SpatialEvent>,
}

impl Member {
    pub fn new(id: String, user: [u8; 32], voice_id: PlayerId, outbox: Outbox) -> Self {
        Self {
            id,
            outbox,
            user,
            handle: String::new(),
            agent: None,
            voice_id,
            voice_key: None,
            alias: String::new(),
            stream_id: None,
            volume: None,
            muted: false,
            pose: None,
        }
    }

    pub fn principal(&self) -> Principal {
        Principal {
            user: self.user,
            agent: self.agent.clone(),
        }
    }

    fn position(&self) -> Option<[f32; 3]> {
        let position = self.pose.as_ref()?.position?;
        Some([position.x, position.y, position.z])
    }

    fn presence(&self, scope: &str, present: bool) -> Body {
        Body::PresenceEvent(pb::PresenceEvent {
            scope: scope.into(),
            participant_id: self.id.clone(),
            present,
            user: self.user.to_vec().into(),
            alias: self.alias.clone(),
            handle: self.handle.clone(),
        })
    }

    fn voice(&self, scope: &str, stream_id: &str, active: bool) -> Body {
        Body::VoiceEvent(pb::VoiceEvent {
            scope: scope.into(),
            participant_id: self.id.clone(),
            stream_id: stream_id.into(),
            active,
            voice_id: self.voice_id,
            volume: self.volume,
            muted: self.muted,
        })
    }
}

struct Scope {
    /// Tells scopes apart in the relay.
    number: u32,
    members: HashMap<String, Member>,
}

impl Scope {
    fn tell_all(&self, body: Body) {
        // No id is empty, so this skips nobody.
        self.tell_others("", body);
    }

    fn tell_others(&self, id: &str, body: Body) {
        let frame = encode(0, body);
        for member in self.members.values().filter(|member| member.id != id) {
            member.outbox.push(frame.clone());
        }
    }
}

#[derive(Default)]
pub struct Hub {
    /// Everyone connected, by participant id.
    clients: HashMap<String, Client>,
    scopes: HashMap<String, Scope>,
    last_number: u32,
    /// What each scope shares, by scope and name. Outlives the scope.
    objects: HashMap<String, BTreeMap<String, Object>>,
}

struct Client {
    user: [u8; 32],
    /// Whether others can write to them, and as whom.
    principal: Option<Principal>,
    outbox: Outbox,
}

/// Something everyone in a scope sees and may be able to change.
pub struct Object {
    pub value: Vec<u8>,
    pub changed: Instant,
    /// Whether only the server's owners may change it.
    pub owners_only: bool,
    /// Whether everyone connected sees it, in the scope or not.
    pub everywhere: bool,
}

impl Hub {
    pub fn add_object(&mut self, scope: String, name: String, object: Object) {
        self.objects.entry(scope).or_default().insert(name, object);
    }

    /// Shows someone who just logged in what everyone sees.
    pub fn connect(&mut self, member: &Member, is_owner: bool) {
        for (scope, objects) in &self.objects {
            for (name, object) in objects.iter().filter(|(_, it)| it.everywhere) {
                member.outbox.send(0, object.event(scope, name, is_owner));
            }
        }
        let client = Client {
            user: member.user,
            principal: (!member.handle.is_empty()).then(|| member.principal()),
            outbox: member.outbox.clone(),
        };
        self.clients.insert(member.id.clone(), client);
    }

    pub fn disconnect(&mut self, id: &str) {
        self.clients.remove(id);
    }

    /// Everyone in any scope, with their alias, other than agents.
    pub fn users(&self) -> HashMap<[u8; 32], String> {
        let members = self
            .scopes
            .values()
            .flat_map(|scope| scope.members.values());
        let members = members.filter(|it| it.agent.is_none());
        members.map(|it| (it.user, it.alias.clone())).collect()
    }

    /// The handles of everyone in a scope who has one.
    pub fn handles(&self, scope: &str) -> Vec<String> {
        let members = self.scopes.get(scope).into_iter();
        let members = members.flat_map(|scope| scope.members.values());
        let handles = members.map(|it| it.handle.clone());
        handles.filter(|it| !it.is_empty()).collect()
    }

    /// Everyone in a scope: their id, what to call them, and where they are if
    /// they say so.
    pub fn people(&self, scope: &str) -> Vec<(String, String, Option<[f32; 3]>)> {
        let members = self.scopes.get(scope).into_iter();
        let members = members.flat_map(|scope| scope.members.values());
        let describe = |it: &Member| {
            let name = match it.handle.is_empty() {
                true => it.alias.clone(),
                false => format!("@{}", it.handle),
            };
            (it.id.clone(), name, it.position())
        };
        members.map(describe).collect()
    }

    pub fn object(&self, scope: &str, name: &str) -> Option<&Object> {
        self.objects.get(scope)?.get(name)
    }

    pub fn rename(&mut self, scope_name: &str, profile: &Member) {
        let id = &profile.id;
        if let Some(scope) = self.scopes.get_mut(scope_name)
            && let Some(member) = scope.members.get_mut(id)
        {
            member.alias.clone_from(&profile.alias);
            if member.handle != profile.handle {
                member.handle.clone_from(&profile.handle);
                member.voice_key = None;
            }
            let news = member.presence(scope_name, true);
            scope.tell_others(id, news);
        }
    }

    /// Whether `id` may change this object.
    pub fn may_change(
        &mut self,
        update: &pb::ObjectPublish,
        id: &str,
        is_owner: impl Fn(&[u8; 32]) -> bool,
    ) -> Result<(), Refusal> {
        let objects = self.objects.get(&update.scope);
        let known = objects.and_then(|it| it.get(&update.name));
        if !known.is_some_and(|it| it.everywhere) {
            self.member(&update.scope, id)?;
        }
        let objects = self.objects.get(&update.scope);
        let Some(object) = objects.and_then(|it| it.get(&update.name)) else {
            return refuse("unknown_object", "there is no such thing here");
        };
        let may_change = |client: &Client| !object.owners_only || is_owner(&client.user);
        if !self.clients.get(id).is_some_and(may_change) {
            return refuse("not_allowed", "only the server's owners may change that");
        }
        Ok(())
    }

    /// Changes an object and tells everyone whom it concerns.
    pub fn change_object(
        &mut self,
        update: pb::ObjectPublish,
        is_owner: impl Fn(&[u8; 32]) -> bool,
    ) {
        let objects = self.objects.get_mut(&update.scope);
        let Some(object) = objects.and_then(|it| it.get_mut(&update.name)) else {
            return;
        };
        object.value = update.value.into();
        object.changed = Instant::now();
        let event = |is_owner| encode(0, object.event(&update.scope, &update.name, is_owner));
        let (for_owners, for_others) = (event(true), event(false));
        let scope = self.scopes.get(&update.scope);
        let is_there = |id| scope.is_some_and(|it| it.members.contains_key(id));
        for (id, client) in &self.clients {
            if object.everywhere || is_there(id) {
                let frame = if is_owner(&client.user) {
                    &for_owners
                } else {
                    &for_others
                };
                client.outbox.push(frame.clone());
            }
        }
    }

    pub fn voice_key(&mut self, id: &str, key: pb::VoiceKey) -> Result<(), Refusal> {
        let member = self.member(&key.scope, id)?;
        if key.participant_id != id
            || key.voice_id != member.voice_id
            || key.device.len() != 32
            || key.key.len() != 32
            || key.signature.len() != 64
            || key.pass.len() > 8192
        {
            return refuse("invalid_voice_key", "invalid voice key or sender");
        }
        member.voice_key = Some(key.clone());
        self.scopes[&key.scope].tell_others(id, Body::VoiceKey(key));
        Ok(())
    }

    pub fn voice_share(&mut self, id: &str, share: pb::VoiceShare) -> Result<(), Refusal> {
        self.member(&share.scope, id)?;
        if share.participant_id != id
            || share.epoch == 0
            || share.signature.len() != 64
            || !(1..=256).contains(&share.sealed.len())
        {
            return refuse("invalid_voice_share", "invalid voice share or sender");
        }
        let Some(recipient) = self.scopes[&share.scope].members.get(&share.to) else {
            return refuse("not_in_scope", "that participant is not here");
        };
        recipient.outbox.send(0, Body::VoiceShare(share));
        Ok(())
    }

    /// Passes on an utterance to those who would hear it: everyone if nobody
    /// here has a position, or else whoever is within `range`.
    pub fn utter(
        &mut self,
        update: pb::UtterancePublish,
        id: &str,
        range: f32,
    ) -> Result<(), Refusal> {
        let from = self.member(&update.scope, id)?.position();
        let event = Body::UtteranceEvent(pb::UtteranceEvent {
            participant_id: id.into(),
            utterance_id: update.utterance_id,
            text: update.text,
            spoken: update.spoken,
            caption: update.caption,
            scope: update.scope.clone(),
        });
        let frame = encode(0, event);
        for member in self.scopes[&update.scope].members.values() {
            let near = match (from, member.position()) {
                (Some(from), Some(to)) => distance(from, to) <= range,
                (None, None) => true,
                _ => false,
            };
            if near && member.id != id {
                member.outbox.push(frame.clone());
            }
        }
        Ok(())
    }

    /// Adds `newcomer` and tells it about everyone and everything there.
    pub fn join(&mut self, name: &str, newcomer: Member, is_owner: bool) {
        let mut news = Vec::new();
        for (object_name, object) in self.objects.get(name).into_iter().flatten() {
            news.push(object.event(name, object_name, is_owner));
        }
        let scope = self.scopes.entry(name.into()).or_insert_with(|| {
            self.last_number = self.last_number.wrapping_add(1);
            Scope {
                number: self.last_number,
                members: HashMap::new(),
            }
        });
        for member in scope.members.values() {
            news.push(member.presence(name, true));
            if let Some(key) = &member.voice_key {
                news.push(Body::VoiceKey(key.clone()));
            }
            if let Some(stream_id) = &member.stream_id {
                news.push(member.voice(name, stream_id, true));
            }
            if let Some(pose) = &member.pose {
                news.push(Body::SpatialEvent(pose.clone()));
            }
        }
        // All at once, as a crowd would not fit into the queue.
        let news = news.into_iter().map(|event| encode(0, event));
        newcomer.outbox.push_all(news.collect());
        scope.tell_all(newcomer.presence(name, true));
        scope.members.insert(newcomer.id.clone(), newcomer);
    }

    pub fn leave(&mut self, name: &str, id: &str) {
        let Some(scope) = self.scopes.get_mut(name) else {
            return;
        };
        if let Some(member) = scope.members.remove(id) {
            if let Some(stream_id) = &member.stream_id {
                scope.tell_all(member.voice(name, stream_id, false));
            }
            scope.tell_all(member.presence(name, false));
        }
        if scope.members.is_empty() {
            self.scopes.remove(name);
        }
    }

    pub fn say(&self, event: pb::TextEvent) {
        if let Some(scope) = self.scopes.get(&event.scope) {
            scope.tell_all(Body::TextEvent(event));
        }
    }

    /// Tells these people, in whichever scopes they are.
    pub fn tell_people(&self, people: &[Principal], body: Body) {
        let frame = encode(0, body);
        for client in self.clients.values() {
            let principal = client.principal.as_ref();
            if principal.is_some_and(|it| people.contains(it)) {
                client.outbox.push(frame.clone());
            }
        }
    }

    /// Tells a user on all of their connections.
    pub fn tell_user(&self, user: &[u8; 32], body: Body) {
        let frame = encode(0, body);
        for client in self.clients.values().filter(|it| it.user == *user) {
            client.outbox.push(frame.clone());
        }
    }

    /// Who is in voice in a conversation.
    pub fn call(&self, scope: &str) -> pb::DirectCall {
        let members = self.scopes.get(scope).into_iter();
        let members = members.flat_map(|scope| scope.members.values());
        let talking = members.filter(|it| it.stream_id.is_some());
        let talking: BTreeSet<_> = talking.map(|it| it.handle.clone()).collect();
        pb::DirectCall {
            scope: scope.into(),
            talking: talking.into_iter().collect(),
        }
    }

    /// Tells everyone in a scope what it keeps.
    pub fn tell_keep(&self, event: &pb::KeepEvent, is_owner: impl Fn(&Member) -> bool) {
        let members = self.scopes.get(&event.scope).into_iter();
        for member in members.flat_map(|scope| scope.members.values()) {
            let writable = is_owner(member);
            let event = pb::KeepEvent {
                writable,
                ..event.clone()
            };
            member.outbox.send(0, Body::KeepEvent(event));
        }
    }

    /// Replaces any other stream the member already has in this scope.
    pub fn start_voice(
        &mut self,
        name: &str,
        id: &str,
        stream_id: String,
        volume: Option<f32>,
        muted: bool,
    ) -> Result<(), Refusal> {
        let member = self.member(name, id)?;
        member.volume = volume;
        member.muted = muted;
        let started = member.voice(name, &stream_id, true);
        let replaced = member.stream_id.replace(stream_id.clone());
        let replaced = replaced.filter(|old| *old != stream_id);
        let stopped = replaced.map(|old| member.voice(name, &old, false));
        for event in stopped.into_iter().chain([started]) {
            self.scopes[name].tell_others(id, event);
        }
        Ok(())
    }

    pub fn stop_voice(&mut self, name: &str, id: &str) {
        if let Ok(member) = self.member(name, id)
            && let Some(stream_id) = member.stream_id.take()
        {
            let stopped = member.voice(name, &stream_id, false);
            self.scopes[name].tell_others(id, stopped);
        }
    }

    /// Passes on a pose unless a newer one has been seen.
    pub fn update_pose(&mut self, id: &str, update: pb::SpatialUpdate) -> Result<(), Refusal> {
        let member = self.member(&update.scope, id)?;
        let newest = member.pose.as_ref().map(|pose| pose.sequence);
        if newest >= Some(update.sequence) {
            return Ok(());
        }
        let event = pb::SpatialEvent {
            scope: update.scope.clone(),
            participant_id: id.into(),
            position: update.position,
            orientation: update.orientation,
            sequence: update.sequence,
            on_phone: update.on_phone,
        };
        member.pose = Some(event.clone());
        self.scopes[&update.scope].tell_others(id, Body::SpatialEvent(event));
        Ok(())
    }

    /// Passes a signal to someone in one of the sender's `scopes`.
    pub fn pass_on(
        &self,
        scopes: &BTreeSet<String>,
        from: &str,
        signal: pb::RtcSignal,
    ) -> Result<(), Refusal> {
        let mut shared = scopes.iter().filter_map(|name| self.scopes.get(name));
        let Some(target) = shared.find_map(|scope| scope.members.get(&signal.to_participant_id))
        else {
            return refuse("not_in_scope", "you share no scope with that participant");
        };
        let signal = pb::RtcSignal {
            from_participant_id: from.into(),
            ..signal
        };
        target.outbox.send(0, Body::RtcSignal(signal));
        Ok(())
    }

    /// Where the relay should put a member who is in voice.
    ///
    /// Those with a position hear only each other, by distance. Everyone else
    /// is in one spot, where all hear all.
    pub fn place(&self, name: &str, id: &str) -> Option<Place> {
        let scope = self.scopes.get(name)?;
        let member = scope.members.get(id)?;
        member.stream_id.as_ref()?;
        let position = member.position();
        let room = scope.number.wrapping_mul(2) + u32::from(position.is_some());
        let position = position.unwrap_or_default();
        Some(Place { room, position })
    }

    fn member(&mut self, name: &str, id: &str) -> Result<&mut Member, Refusal> {
        let scope = self.scopes.get_mut(name);
        match scope.and_then(|scope| scope.members.get_mut(id)) {
            Some(member) => Ok(member),
            None => refuse("not_in_scope", "subscribe to that scope first"),
        }
    }
}

impl Object {
    fn event(&self, scope: &str, name: &str, is_owner: bool) -> Body {
        Body::ObjectEvent(pb::ObjectEvent {
            scope: scope.into(),
            name: name.into(),
            value: self.value.clone().into(),
            age_ms: self.changed.elapsed().as_millis() as u64,
            writable: is_owner || !self.owners_only,
        })
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let squares = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b));
    squares.sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newcomers_get_past_a_large_crowd() {
        let mut hub = Hub::default();
        let mut queues = Vec::new();
        for id in 0..=OUTBOX_CAPACITY as u32 + 1 {
            let (outbox, queue) = Outbox::new();
            queues.push((queue, outbox.overflow()));
            hub.join(
                "hall",
                Member::new(id.to_string(), [0; 32], id, outbox),
                false,
            );
        }
        let (queue, _) = queues.last_mut().unwrap();
        let crowd = queue.main.try_recv().unwrap();
        assert_eq!(crowd.len(), OUTBOX_CAPACITY + 1);
    }
}
