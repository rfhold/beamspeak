//! Private calls that ring. Whoever needs both locks takes the hub's first.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, CallState};
use uuid::Uuid;

use crate::Shared;
use crate::access::User;
use crate::connection::{Refusal, now_ms, refuse};
use crate::hub::{Hub, Member};
use crate::people::{DIRECT, Principal};
use crate::talk::{Talker, or_unsaved};

/// How long, unless the configuration says something else.
const RING: Duration = Duration::from_secs(45);

/// Those that ring now, by scope.
#[derive(Default)]
pub struct Calls(Mutex<HashMap<String, Call>>);

struct Call {
    id: String,
    caller: Member,
    ringing: BTreeSet<User>,
    is_answered: bool,
    expires_ms: i64,
}

impl Call {
    fn event(&self, scope: &str, state: CallState) -> pb::CallEvent {
        pb::CallEvent {
            scope: scope.into(),
            call_id: self.id.clone(),
            from: Some(pb::Person {
                user: self.caller.user.to_vec().into(),
                handle: self.caller.handle.clone(),
            }),
            state: state.into(),
            expires_ms: self.expires_ms,
            declined_by: String::new(),
        }
    }

    fn tell(&self, hub: &Hub, user: &User, scope: &str, state: CallState) {
        tell(hub, user, self.event(scope, state));
    }
}

/// Reaches all devices of a person, but not their agents.
fn tell(hub: &Hub, user: &User, event: pb::CallEvent) {
    hub.tell_people(&[Principal::person(*user)], Body::CallEvent(event));
}

impl Calls {
    /// The calls that someone could answer now.
    pub fn ringing(&self, user: &User) -> Vec<pb::CallEvent> {
        let calls = self.0.lock().unwrap();
        let ringing = calls.iter().filter(|(_, it)| it.ringing.contains(user));
        let events = ringing.map(|(scope, it)| it.event(scope, CallState::Unspecified));
        events.collect()
    }

    /// Stops what rings between two people who may no longer call each other.
    pub fn end_between(&self, hub: &Hub, a: &User, b: &User) {
        self.0.lock().unwrap().retain(|scope, call| {
            for (caller, other) in [(a, b), (b, a)] {
                if call.caller.user == *caller && call.ringing.remove(other) {
                    call.tell(hub, other, scope, CallState::Cancelled);
                }
            }
            !call.ringing.is_empty()
        });
    }
}

impl Shared {
    /// Notices who answered, and whether the caller left. To be called whenever
    /// someone comes to a conversation's voice or leaves it.
    pub fn follow_call(self: &Arc<Self>, hub: &Hub, scope: &str) {
        let mut calls = self.calls.0.lock().unwrap();
        let Some(call) = calls.get_mut(scope) else {
            return;
        };
        let talking = hub.talking(scope);
        let answered: Vec<_> = call.ringing.intersection(&talking).copied().collect();
        for user in answered {
            call.ringing.remove(&user);
            call.is_answered = true;
            call.tell(hub, &user, scope, CallState::Answered);
        }
        if call.ringing.is_empty() {
            calls.remove(scope);
        } else if !talking.contains(&call.caller.user) {
            self.end_call(hub, &mut calls, scope, CallState::Cancelled);
        }
    }

    fn end_call(
        self: &Arc<Self>,
        hub: &Hub,
        calls: &mut HashMap<String, Call>,
        scope: &str,
        state: CallState,
    ) {
        let Some(call) = calls.remove(scope) else {
            return;
        };
        for user in &call.ringing {
            call.tell(hub, user, scope, state);
        }
        if state == CallState::Missed {
            call.tell(hub, &call.caller.user, scope, state);
        }
        if call.is_answered {
            return;
        }
        let talker = Talker {
            member: call.caller,
            shared: Arc::clone(self),
        };
        let scope = scope.to_owned();
        // There is none if the whole server stops.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(refusal) = talker.note_missed_call(&scope).await {
                    eprintln!("cannot note a missed call: {}", refusal.message);
                }
            });
        }
    }
}

impl Talker {
    /// Has everyone else in a conversation ring. The caller waits in its voice.
    pub async fn ring(&self, scope: &str) -> Result<(), Refusal> {
        if !scope.starts_with(DIRECT) || self.member.agent.is_some() {
            return refuse("not_allowed", "only people can call, and only in private");
        }
        self.check_entry(scope).await?;
        let people = self.people(scope).await?;
        self.check_contact(scope, &people).await?;
        let shared = &self.shared;
        let hub = shared.hub.lock().unwrap();
        let talking = hub.talking(scope);
        if !talking.contains(&self.member.user) {
            return refuse("not_in_voice", "join voice there first");
        }
        let mut calls = shared.calls.0.lock().unwrap();
        if calls.contains_key(scope) {
            return Ok(());
        }
        let others = people.iter().filter(|it| it.agent.is_none());
        let others = others.map(|it| it.user);
        let ringing: BTreeSet<_> = others.filter(|it| !talking.contains(it)).collect();
        if ringing.is_empty() {
            return refuse("nobody_to_call", "there is nobody left to call");
        }
        let time = shared.config.ring.unwrap_or(RING);
        let call = Call {
            id: Uuid::new_v4().to_string(),
            caller: self.member.detached(),
            ringing,
            is_answered: false,
            expires_ms: now_ms() + time.as_millis() as i64,
        };
        for user in &call.ringing {
            call.tell(&hub, user, scope, CallState::Unspecified);
        }
        let id = call.id.clone();
        calls.insert(scope.into(), call);
        let (shared, scope) = (Arc::clone(shared), scope.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(time).await;
            let hub = shared.hub.lock().unwrap();
            let mut calls = shared.calls.0.lock().unwrap();
            if calls.get(&scope).is_some_and(|it| it.id == id) {
                shared.end_call(&hub, &mut calls, &scope, CallState::Missed);
            }
        });
        Ok(())
    }

    pub fn decline(&self, scope: &str) {
        let hub = self.shared.hub.lock().unwrap();
        let mut calls = self.shared.calls.0.lock().unwrap();
        let me = &self.member.user;
        let Some(call) = calls.get_mut(scope) else {
            return;
        };
        if !call.ringing.remove(me) {
            return;
        }
        let event = pb::CallEvent {
            declined_by: self.member.handle.clone(),
            ..call.event(scope, CallState::Declined)
        };
        tell(&hub, me, event.clone());
        tell(&hub, &call.caller.user, event);
        if call.ringing.is_empty() {
            calls.remove(scope);
        }
    }

    /// Leaves a record in the conversation, as the caller.
    async fn note_missed_call(&self, scope: &str) -> Result<(), Refusal> {
        let mut history = self.history(scope).await?;
        let Member {
            id,
            user,
            alias,
            handle,
            ..
        } = &self.member;
        let event = pb::TextEvent {
            scope: scope.into(),
            event_id: Uuid::new_v4().to_string(),
            participant_id: id.clone(),
            timestamp_ms: now_ms(),
            user: user.to_vec().into(),
            alias: alias.clone(),
            handle: handle.clone(),
            missed_call: true,
            ..Default::default()
        };
        let keeps = history.as_mut().is_some_and(|it| it.keep().on);
        let news = match history.as_mut().filter(|_| keeps) {
            Some(history) => or_unsaved(history.add(event).await)?,
            None => vec![event],
        };
        or_unsaved(self.shared.announce(scope, news).await)?;
        match history.as_mut().filter(|_| keeps).map(|it| it.newest()) {
            Some(number) => self.read(scope, number).await,
            None => Ok(()),
        }
    }
}
