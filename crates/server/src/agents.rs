//! Agents that listen. Their requests come one by one, so the server keeps
//! their place in the channels for them.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message};
use beamspeak_tower::{CHANNEL, LAYOUT};
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message as Frame;

use crate::Shared;
use crate::access::Standing;
use crate::connection::RateLimiter;
use crate::hub::{Member, Outbox, Queues};
use crate::people::{Principal, is_private};

/// How long an agent stays after it stops listening, as it may only be getting
/// a new token.
const LINGER: Duration = Duration::from_secs(30);
/// How many messages to remember of a scope that does not keep them.
const MAX_HEARD: usize = 100;
const MAX_STREAMS: usize = 16;
const NEWS_CAPACITY: usize = 256;
const REQUESTS_PER_SECOND: f64 = 5.0;
const REQUEST_BURST: f64 = 60.0;
const MAX_IDLE: usize = 1000;

#[derive(Default)]
pub struct Agents {
    // Keep retirement atomic with request dispatch, without one global writer.
    pub lifecycle: [tokio::sync::RwLock<()>; 32],
    present: Mutex<HashMap<Principal, Agent>>,
    limits: Mutex<HashMap<Principal, RateLimiter>>,
}

struct Agent {
    retired: tokio::sync::watch::Sender<bool>,
    member: Member,
    /// How many streams listen to each scope.
    scopes: HashMap<String, usize>,
    streams: usize,
    heard: HashMap<String, VecDeque<pb::TextEvent>>,
    news: broadcast::Sender<News>,
}

/// What an agent may want to know at once.
#[derive(Debug, Clone)]
pub enum News {
    Said(Arc<pb::TextEvent>),
    /// How long a scope keeps messages has changed.
    Kept(String),
    /// There is a new conversation, or a new channel.
    Listed,
    /// Someone near its body said something, or not so near.
    Uttered(Arc<pb::UtteranceEvent>),
    /// Its surroundings have changed, perhaps by what someone said.
    Nearby(Option<Value>),
}

/// Has an agent be in these scopes until dropped, and a bit longer.
pub struct Listening {
    pub retired: tokio::sync::watch::Receiver<bool>,
    shared: Arc<Shared>,
    member: Member,
    scopes: Vec<String>,
    /// Those of them where others can see it.
    shown: Vec<String>,
    pub news: broadcast::Receiver<News>,
    /// Whether it may stay for that bit.
    pub lingers: bool,
}

impl Agents {
    pub fn changed(&self, user: &[u8; 32]) {
        for (principal, agent) in self.present.lock().unwrap().iter() {
            if principal.user == *user {
                let _ = agent.news.send(News::Listed);
            }
        }
    }

    pub fn retire(&self, shared: &Shared, principal: &Principal) {
        shared.bodies.leave(principal);
        let mut present = self.present.lock().unwrap();
        if let Some(agent) = present.remove(principal) {
            agent.retired.send_replace(true);
            shared.hub.lock().unwrap().disconnect(&agent.member.id);
        }
    }

    /// Whether an agent may make another request now.
    pub fn allow(&self, principal: &Principal) -> bool {
        let mut limits = self.limits.lock().unwrap();
        if limits.len() >= MAX_IDLE {
            limits.retain(|_, limit| !limit.is_idle());
        }
        let limit = limits.entry(principal.clone());
        let factor = if principal.agent.is_none() {
            MAX_STREAMS as f64
        } else {
            1.0
        };
        let new = || RateLimiter::new(REQUESTS_PER_SECOND * factor, REQUEST_BURST * factor);
        limit.or_insert_with(new).allow()
    }

    /// The participant that the agent is now, if it listens.
    pub fn id(&self, principal: &Principal) -> Option<String> {
        let present = self.present.lock().unwrap();
        Some(present.get(principal)?.member.id.clone())
    }

    /// Whether it listens to a scope that is still there.
    pub fn listens(&self, principal: &Principal, scope: &str) -> bool {
        let present = self.present.lock().unwrap();
        let agent = present.get(principal);
        agent.is_some_and(|it| it.scopes.contains_key(scope))
    }

    pub fn tell(&self, principal: &Principal, news: News) {
        let present = self.present.lock().unwrap();
        if let Some(agent) = present.get(principal) {
            // Fails only if nobody listens right now.
            let _ = agent.news.send(news);
        }
    }

    /// What the agent heard in a scope since it began to listen.
    pub fn heard(&self, principal: &Principal, scope: &str) -> Vec<pb::TextEvent> {
        let present = self.present.lock().unwrap();
        let heard = present.get(principal).and_then(|it| it.heard.get(scope));
        heard.into_iter().flatten().cloned().collect()
    }
}

/// `None` if the agent has too many streams already. `member` is who it becomes
/// unless it is there.
pub fn listen(shared: &Arc<Shared>, member: &Member, scopes: Vec<String>) -> Option<Listening> {
    let principal = member.principal();
    let mut present = shared.agents.present.lock().unwrap();
    let agent = present.entry(principal.clone()).or_insert_with(|| {
        let (outbox, mut queues) = Outbox::new();
        let mut member = member.clone();
        member.outbox = outbox;
        let standing = match shared.standing(&member.user) {
            Standing::Owner => Standing::Member,
            standing => standing,
        };
        shared.hub.lock().unwrap().connect(&member, standing);
        // It has not asked for how things are, only for what changes.
        while queues.main.try_recv().is_ok() {}
        let id = member.id.clone();
        tokio::spawn(hear(Arc::clone(shared), principal.clone(), id, queues));
        Agent {
            retired: tokio::sync::watch::Sender::new(false),
            member,
            scopes: HashMap::new(),
            streams: 0,
            heard: HashMap::new(),
            news: broadcast::Sender::new(NEWS_CAPACITY),
        }
    });
    if agent.streams == MAX_STREAMS {
        return None;
    }
    agent.streams += 1;
    for scope in &scopes {
        let count = agent.scopes.entry(scope.clone()).or_default();
        if *count == 0 {
            let member = agent.member.clone();
            let mut hub = shared.hub.lock().unwrap();
            // Its stream ends soon if it lost access since it asked.
            if is_private(scope) || shared.since(&member.user, scope).is_some() {
                hub.join(scope, member, false);
            }
        }
        *count += 1;
    }
    Some(Listening {
        retired: agent.retired.subscribe(),
        shared: Arc::clone(shared),
        member: agent.member.clone(),
        scopes,
        shown: Vec::new(),
        news: agent.news.subscribe(),
        lingers: true,
    })
}

/// Takes in what reaches an agent until it is gone.
async fn hear(shared: Arc<Shared>, principal: Principal, id: String, mut queues: Queues) {
    // It gets this again when it enters the tower.
    let mut layout = {
        let hub = shared.hub.lock().unwrap();
        let layout = hub.object(CHANNEL, LAYOUT);
        layout.map(|it| it.value.clone()).unwrap_or_default()
    };
    while let Some(batch) = queues.main.recv().await {
        for frame in batch {
            let Frame::Binary(bytes) = frame else {
                continue;
            };
            let body = Envelope::decode(bytes).ok().and_then(|it| it.body);
            let mut present = shared.agents.present.lock().unwrap();
            let Some(agent) = present.get_mut(&principal).filter(|it| it.member.id == id) else {
                return;
            };
            let news = match body {
                Some(Body::TextEvent(event)) if event.erased || event.missed_call => continue,
                Some(Body::TextEvent(event)) => {
                    if event.number == 0 {
                        let heard = agent.heard.entry(event.scope.clone()).or_default();
                        if heard.len() == MAX_HEARD {
                            heard.pop_front();
                        }
                        heard.push_back(event.clone());
                    }
                    // Or it might answer itself for ever.
                    if event.handle == agent.member.handle {
                        continue;
                    }
                    News::Said(Arc::new(event))
                }
                Some(Body::UtteranceEvent(event)) => News::Uttered(Arc::new(event)),
                Some(Body::KeepEvent(event)) => News::Kept(event.scope),
                Some(Body::Direct(_) | Body::ChannelList(_)) => News::Listed,
                Some(Body::ChannelGone(pb::ChannelGone { scope })) => {
                    agent.scopes.remove(&scope);
                    agent.heard.remove(&scope);
                    News::Listed
                }
                Some(Body::ObjectEvent(it)) if (&*it.scope, &*it.name) == (CHANNEL, LAYOUT) => {
                    if it.value == layout {
                        continue;
                    }
                    layout = it.value.into();
                    News::Listed
                }
                _ => continue,
            };
            // Fails only if nobody listens right now.
            let _ = agent.news.send(news);
        }
    }
}

impl Listening {
    /// Who the agent is to others.
    pub fn member(&self) -> &Member {
        &self.member
    }

    /// Has others see it where it listens, in place of an earlier one.
    pub fn show(&mut self, earlier: Option<&mut Self>) {
        self.shown = self.scopes.clone();
        self.set_shown(true);
        if let Some(earlier) = earlier {
            earlier.shown.retain(|it| !self.scopes.contains(it));
        }
    }

    fn set_shown(&self, shown: bool) {
        let mut hub = self.shared.hub.lock().unwrap();
        for scope in &self.shown {
            hub.set_shown(scope, &self.member.id, shown);
        }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.set_shown(false);
        let shared = Arc::clone(&self.shared);
        let principal = self.member.principal();
        let scopes = std::mem::take(&mut self.scopes);
        if self.lingers
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                tokio::time::sleep(LINGER).await;
                leave(&shared, &principal, &scopes);
            });
        } else {
            leave(&shared, &principal, &scopes);
        }
    }
}

fn leave(shared: &Shared, principal: &Principal, scopes: &[String]) {
    let mut present = shared.agents.present.lock().unwrap();
    let Some(agent) = present.get_mut(principal) else {
        return;
    };
    let mut hub = shared.hub.lock().unwrap();
    for scope in scopes {
        let Some(count) = agent.scopes.get_mut(scope) else {
            continue;
        };
        *count -= 1;
        if *count == 0 {
            agent.scopes.remove(scope);
            agent.heard.remove(scope);
            hub.leave(scope, &agent.member.id);
        }
    }
    agent.streams -= 1;
    if agent.streams == 0 {
        hub.disconnect(&agent.member.id);
        present.remove(principal);
    }
}
