//! Calls that ring, and what else the user may want to be told of.

use std::collections::BTreeMap;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, CallState};

use super::{Output, Session, shown_alias};
use crate::client::Alert;
use crate::state::{Ring, is_direct};

/// In ticks: 50 seconds. Servers end calls before that.
const MAX_RINGING: u64 = 1000;

#[derive(Default)]
pub(super) struct News {
    /// Calls that the user could answer, by scope, and since which tick.
    rings: BTreeMap<String, (Ring, u64)>,
    /// Whether to have the others ring as soon as the user is in voice.
    ring_due: bool,
    /// The number of the request that did so.
    rang: Option<u64>,
    /// [`Output::Alert`] and [`Output::Calm`], for the client to decide on.
    alerts: Vec<Output>,
}

impl Session {
    /// Joins voice in this conversation, and has the others ring if wanted.
    pub(crate) fn call(&mut self, ring: bool) {
        if self.state.in_voice {
            return;
        }
        self.news.ring_due = ring;
        self.set_voice(true);
        self.news.ring_due &= self.state.in_voice;
    }

    /// To be called once the server knows that the user is in voice.
    pub(super) fn ring(&mut self) {
        if !std::mem::take(&mut self.news.ring_due) {
            return;
        }
        let scope = self.state.channel.clone();
        let Some(direct) = self.state.directs.get(&scope) else {
            return;
        };
        let away = |it: &&String| !it.contains('/') && !direct.talking.contains(*it);
        self.state.calling = direct.people.iter().filter(away).cloned().collect();
        self.send(Body::CallRing(pb::CallRing { scope }));
        self.news.rang = Some(self.last_id);
    }

    pub(super) fn stop_calling(&mut self) {
        self.news.ring_due = false;
        self.news.rang = None;
        self.state.calling.clear();
    }

    /// Those that still ring follow each list of conversations.
    pub(super) fn forget_rings(&mut self) {
        self.news.rings.clear();
    }

    pub(super) fn tick_rings(&mut self) {
        let ticks = self.ticks;
        let rings = &mut self.news.rings;
        rings.retain(|_, (_, since)| ticks - *since < MAX_RINGING);
    }

    pub(super) fn has_rung(&self, request: u64) -> bool {
        self.news.rang == Some(request)
    }

    pub(super) fn ring_failed(&mut self, error: &pb::Error) {
        self.stop_calling();
        // They called at the same time, or came just before.
        if error.code != "nobody_to_call" {
            self.notice(&error.message);
        }
    }

    pub(super) fn follow_call(&mut self, event: pb::CallEvent) {
        let state = event.state();
        let from = event.from.unwrap_or_default();
        let user = from.user.as_ref().try_into().unwrap_or_default();
        if user != self.user {
            let rings = &mut self.news.rings;
            if state == CallState::Unspecified {
                if is_direct(&event.scope) {
                    let ring = Ring {
                        server: self.state.server.clone(),
                        scope: event.scope.clone(),
                        id: event.call_id,
                        from: shown_alias(&from.handle, ""),
                        user,
                        expires_ms: event.expires_ms,
                        ..Default::default()
                    };
                    rings.insert(event.scope, (ring, self.ticks));
                }
            } else if rings
                .get(&event.scope)
                .is_some_and(|it| it.0.id == event.call_id)
            {
                rings.remove(&event.scope);
            }
            return;
        }
        // Another device of the user may be the one that calls.
        if event.scope != self.state.channel || self.state.calling.is_empty() {
            return;
        }
        match state {
            CallState::Declined => {
                let who = shown_alias(&event.declined_by, "");
                let calling = &mut self.state.calling;
                calling.retain(|it| !it.eq_ignore_ascii_case(&who));
                self.notice(&format!("{who} declined the call"));
            }
            // The conversation gets a record of that.
            CallState::Missed => self.state.calling.clear(),
            _ => return,
        }
        let is_alone = !self.state.members.values().any(|it| it.in_voice);
        if self.state.calling.is_empty() && is_alone {
            self.set_voice(false);
        }
    }

    pub(crate) fn rings(&self) -> impl Iterator<Item = Ring> {
        let rings = self.news.rings.values().map(|it| &it.0);
        let rings = rings.filter(|it| !self.state.blocked.contains_key(&it.user));
        rings.map(|it| {
            let people = self.state.directs.get(&it.scope).map(|it| it.people.iter());
            let others = people
                .into_iter()
                .flatten()
                .filter(|name| **name != it.from);
            Ring {
                with: others.cloned().collect(),
                quiet: self.state.silenced.contains(&it.scope),
                ..it.clone()
            }
        })
    }

    /// Shows the calls from every server.
    pub(crate) fn set_ringing(&mut self, ringing: &[Ring]) {
        if self.state.ringing != ringing {
            self.state.ringing = ringing.to_vec();
        }
    }

    pub(crate) fn decline(&mut self, scope: &str) {
        if self.news.rings.remove(scope).is_some() {
            let scope = scope.into();
            self.send(Body::CallDecline(pb::CallDecline { scope }));
        }
    }

    /// Whether to tell the user of what happens in a channel or conversation.
    pub(crate) fn silence(&mut self, scope: &str, silent: bool) {
        if self.state.is_online() && !scope.is_empty() {
            self.send(Body::Mute(pb::Mute {
                scope: scope.into(),
                muted: silent,
            }));
        }
    }

    /// Tells of a message in a conversation of the user.
    pub(super) fn alert_message(&mut self, event: &pb::TextEvent) {
        let who = shown_name(event);
        let title = match event.missed_call {
            true => format!("Missed call from {who}"),
            false => format!("{who} wrote to you"),
        };
        let direct = self.state.directs.get(&event.scope);
        let body = match direct.filter(|it| it.people.len() > 1) {
            Some(direct) => format!("In the conversation with {}", direct.name()),
            None => String::new(),
        };
        self.alert(&event.scope, title, body);
    }

    /// Notes a copy of what mentions the user.
    pub(super) fn note_mention(&mut self, event: pb::TextEvent) {
        let origin = &event.origin;
        // Conversations tell of every message anyway.
        if self.is_blocked(&event.user) || origin.is_empty() || is_direct(origin) {
            return;
        }
        let title = format!("{} mentioned you in #{origin}", shown_name(&event));
        self.alert(origin, title, String::new());
        if event.origin != self.state.channel {
            self.state.mentioned.insert(event.origin);
        }
    }

    fn alert(&mut self, scope: &str, title: String, body: String) {
        if !self.state.silenced.contains(scope) {
            self.news.alerts.push(Output::Alert(Alert {
                tag: self.alert_tag(scope),
                server: self.state.server.clone(),
                scope: scope.into(),
                title,
                body,
            }));
        }
    }

    /// The user has read this on some device.
    pub(super) fn calm(&mut self, scope: &str) {
        let tag = self.alert_tag(scope);
        self.news.alerts.push(Output::Calm(tag));
    }

    fn alert_tag(&self, scope: &str) -> String {
        format!("{} {scope}", self.state.server)
    }

    pub(crate) fn take_alerts(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.news.alerts)
    }
}

fn shown_name(event: &pb::TextEvent) -> String {
    match shown_alias(&event.handle, "") {
        name if name.is_empty() => "Someone".into(),
        name => name,
    }
}
