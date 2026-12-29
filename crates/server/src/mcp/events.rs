//! The events extension, with which clients wake agents. Unlike resources that
//! change, events carry all there is to know, and those that were kept come
//! again to whoever missed them.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use axum::response::Response;
use beamspeak_protocol as pb;
use chrono::{DateTime, SecondsFormat};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::time::{interval, interval_at};
use uuid::Uuid;

use super::place::{Place, describe_message};
use super::{Agent, Failure, end, fail, invalid, notification, respond};
use crate::agents::{Listening, News, listen};
use crate::connection::{MEMBER_CHECK, now_ms, until};
use crate::people::DIRECT;
use crate::talk::or_unsaved;

pub const EXTENSION: &str = "io.modelcontextprotocol/events";

const NOT_FOUND: i64 = -32023;
const FORBIDDEN: i64 = -32024;
const EXHAUSTED: i64 = -32025;

const MENTION: &str = "mention";
const DIRECT_MESSAGE: &str = "direct_message";
const CHANNEL_MESSAGE: &str = "channel_message";
const HEARD_NEARBY: &str = "heard_nearby";

/// Unless the client suggests something else within these limits.
const HEARTBEAT_MS: u64 = 15_000;
const MIN_HEARTBEAT_MS: u64 = 1_000;
const MAX_HEARTBEAT_MS: u64 = 60_000;
/// How long a message may take from getting its time to getting here.
const DELAY_MS: i64 = 10_000;

/// What to send events of, and from when on.
struct Watch {
    id: Value,
    sender: mpsc::Sender<super::Delivery>,
    retired: super::Retirement,
    agent: Agent,
    name: &'static str,
    place: Place,
    heartbeat: Duration,
    /// The time up to which the client knows everything. `None` where nothing
    /// is kept that could be sent again.
    cursor: Option<i64>,
    /// Those just sent from what was kept, as they may also arrive as news.
    repeated: HashSet<String>,
}

/// Messages that were missed, and whether there were even more.
type Missed = (Vec<pb::TextEvent>, bool);

impl Agent {
    pub fn events(&self) -> Value {
        let nothing = json!({ "type": "object", "additionalProperties": false });
        let string = |description: &str| json!({ "type": "string", "description": description });
        let message = json!({
            "type": "object",
            "properties": {
                "from": string("The handle of who wrote it, vouched for by the server."),
                "name": string("What they call themselves, if they have no handle."),
                "text": string("Markdown."),
                "time": string("When it was written."),
                "number": { "type": "integer", "description": "Its place, if it is kept." },
                "in": string("The URI of the channel or conversation where it was said."),
            },
            "required": ["text", "time", "in"],
        });
        let describe = |name: &str, description: &str, input: &Value, payload: &Value| {
            json!({
                "name": name,
                "description": description,
                "delivery": ["push"],
                "inputSchema": input,
                "payloadSchema": payload,
            })
        };
        let mut events = vec![
            describe(
                MENTION,
                "Someone mentions you, anywhere.",
                &nothing,
                &message,
            ),
            describe(
                DIRECT_MESSAGE,
                "Someone writes in a private conversation that you are in.",
                &nothing,
                &message,
            ),
            describe(
                CHANNEL_MESSAGE,
                "Someone writes in a channel.",
                &json!({
                    "type": "object",
                    "properties": { "channel": string("Its name.") },
                    "required": ["channel"],
                    "additionalProperties": false,
                }),
                &message,
            ),
        ];
        if self.has_tower() {
            events.push(describe(
                HEARD_NEARBY,
                "Someone near you in the tower says something. You have to enter it yourself, \
                 and stay there for as long as you wait for this.",
                &nothing,
                &json!({
                    "type": "object",
                    "properties": {
                        "from": string("The handle of who said it."),
                        "text": string("What they said."),
                        "spoken": {
                            "type": "boolean",
                            "description": "Whether this is a caption of their voice.",
                        },
                        "time": string("When they said it."),
                    },
                    "required": ["from", "text", "spoken", "time"],
                }),
            ));
        }
        for event in &mut events {
            event["inputSchema"]["properties"]["agent"] =
                string("Short agent name. Omit for the login default.");
            event["payloadSchema"]["properties"]["agent"] =
                string("Short name of the agent that received this event.");
        }
        events.into()
    }

    /// The event with this name, and what it is about.
    async fn event(&self, params: &Value) -> Result<(&'static str, Place), Failure> {
        let bad = StatusCode::BAD_REQUEST;
        let empty = serde_json::Map::new();
        let arguments = match &params["arguments"] {
            Value::Null => &empty,
            Value::Object(arguments) => arguments,
            _ => return invalid("arguments is an object"),
        };
        let (name, place) = match params["name"].as_str().unwrap_or_default() {
            MENTION => (MENTION, Place::Mentions),
            DIRECT_MESSAGE => (DIRECT_MESSAGE, Place::Directs),
            HEARD_NEARBY if self.has_tower() => (HEARD_NEARBY, Place::Surroundings),
            CHANNEL_MESSAGE => {
                let channel = arguments.get("channel").and_then(Value::as_str);
                let channel = channel.map(|it| it.strip_prefix('#').unwrap_or(it));
                let place = channel.map(|it| Place::Channel(it.into()));
                // Checks the name, too.
                let place = place.filter(|it| Place::parse(&it.uri()).is_some());
                let Some(place) = place else {
                    return invalid("channel is the name of a channel");
                };
                (CHANNEL_MESSAGE, place)
            }
            name => return fail(bad, NOT_FOUND, format!("there is no event {name}")),
        };
        let expected =
            usize::from(name == CHANNEL_MESSAGE) + usize::from(arguments.contains_key("agent"));
        if arguments.len() != expected {
            return invalid(format!("{name} has no such arguments"));
        }
        if !self.may_read(&place).await? {
            return fail(bad, FORBIDDEN, "you may not listen there");
        }
        Ok((name, place))
    }

    /// What others said at this place after that time.
    async fn missed(&self, place: &Place, since: i64) -> Result<Missed, Failure> {
        let scopes = match place {
            Place::Directs => {
                let directs = self.0.directs().await?;
                directs.into_iter().map(|it| it.scope).collect()
            }
            _ => Vec::from_iter(place.scope(&self.0.member)),
        };
        let mut missed = Vec::new();
        let mut is_cut = false;
        for scope in scopes {
            let first = self.0.entry(&scope).await?;
            let Some(mut history) = self.0.history(&scope).await? else {
                continue;
            };
            let (page, more) = or_unsaved(history.page(first, 0, 0, now_ms()).await)?;
            is_cut |= more && page.first().is_some_and(|it| it.timestamp_ms > since);
            missed.extend(page.into_iter().filter(|it| {
                // Or it might answer itself for ever.
                !it.erased
                    && !it.missed_call
                    && it.timestamp_ms > since
                    && it.handle != self.0.member.handle
            }));
        }
        missed.sort_by_key(|it| it.timestamp_ms);
        Ok((missed, is_cut))
    }
}

/// From when on to send events, and whether that leaves some out.
fn start(params: &Value, now: i64) -> (i64, bool) {
    let Some(cursor) = params["cursor"].as_str() else {
        return (now, false);
    };
    let Ok(cursor) = cursor.parse::<i64>() else {
        return (now, true);
    };
    let oldest = params["maxAgeMs"].as_u64().map_or(i64::MIN, |it| {
        now.saturating_sub(i64::try_from(it).unwrap_or(i64::MAX))
    });
    (cursor.max(oldest), oldest > cursor)
}

/// Sends events until the client leaves or its token expires.
pub async fn stream(
    agent: Agent,
    id: &Value,
    params: &Value,
    expires: SystemTime,
) -> Result<Response, Failure> {
    let (name, place) = agent.event(params).await?;
    let member = &agent.0.member;
    // Before looking at what was missed, so that nothing gets lost in between.
    let scopes = place.scope(member).into_iter().collect();
    let Some(listening) = listen(&agent.0.shared, member, scopes) else {
        let status = StatusCode::TOO_MANY_REQUESTS;
        return fail(status, EXHAUSTED, "you have too many streams open");
    };
    let (mut cursor, mut missed) = (None, Missed::default());
    if place != Place::Surroundings {
        let (since, is_late) = start(params, now_ms());
        missed = agent.missed(&place, since).await?;
        missed.1 |= is_late;
        cursor = Some(since);
    }
    let heartbeat = params["heartbeatMs"].as_u64().unwrap_or(HEARTBEAT_MS);
    let heartbeat = heartbeat.clamp(MIN_HEARTBEAT_MS, MAX_HEARTBEAT_MS);
    let (sender, receiver) = mpsc::channel(16);
    let watch = Watch {
        id: id.clone(),
        sender: sender.clone(),
        retired: listening.retired.clone(),
        agent,
        name,
        place,
        heartbeat: Duration::from_millis(heartbeat),
        cursor,
        repeated: HashSet::new(),
    };
    let retired = listening.retired.clone();
    let end = end(id);
    tokio::spawn(async move {
        super::until_retired(retired, watch.run(listening, missed, expires)).await;
        let _ = sender.send((end, None)).await;
    });
    Ok(respond(receiver, None))
}

impl Watch {
    async fn run(mut self, mut listening: Listening, missed: Missed, expires: SystemTime) {
        if !self.begin(missed).await {
            return;
        }
        let mut check = interval(MEMBER_CHECK);
        let first = tokio::time::Instant::now() + self.heartbeat;
        let mut heartbeat = interval_at(first, self.heartbeat);
        let mut expired = std::pin::pin!(until(Some(expires)));
        loop {
            let news = tokio::select! {
                news = listening.news.recv() => news,
                _ = check.tick() => {
                    let talker = &self.agent.0;
                    if self.agent.may_stay([&self.place].into_iter()) {
                        talker.shared.bodies.touch(&talker.member.principal());
                        continue;
                    }
                    listening.lingers = false;
                    let error = json!({ "code": FORBIDDEN, "message": "you are no longer welcome" });
                    self.notify("terminated", json!({ "error": error })).await;
                    break;
                }
                _ = heartbeat.tick() => {
                    self.cursor = self.cursor.map(|it| it.max(now_ms() - DELAY_MS));
                    let position = json!({ "cursor": self.position() });
                    if !self.notify("heartbeat", position).await {
                        return;
                    }
                    continue;
                }
                () = &mut expired => break,
                () = self.sender.closed() => return,
            };
            let is_open = match news {
                Ok(News::Said(event)) => !self.is_wanted(&event) || self.tell(&event).await,
                Ok(News::Nearby(Some(heard))) if self.place == Place::Surroundings => {
                    self.send(Uuid::new_v4().to_string(), now_ms(), heard).await
                }
                Ok(_) => true,
                Err(RecvError::Lagged(_)) => self.catch_up().await,
                Err(RecvError::Closed) => break,
            };
            if !is_open {
                return;
            }
        }
    }

    fn is_wanted(&self, event: &pb::TextEvent) -> bool {
        let is_there = match self.place {
            Place::Directs => event.scope.starts_with(DIRECT),
            _ => self.place.scope(&self.agent.0.member).as_ref() == Some(&event.scope),
        };
        is_there && !self.repeated.contains(&event.event_id)
    }

    /// After too much at once.
    async fn catch_up(&mut self) -> bool {
        let Some(cursor) = self.cursor else {
            return self.begin((Vec::new(), true)).await;
        };
        let missed = self.agent.missed(&self.place, cursor).await;
        self.begin(missed.unwrap_or((Vec::new(), true))).await
    }

    /// Says from where it goes on, and sends what was missed.
    async fn begin(&mut self, (missed, is_cut): Missed) -> bool {
        let active = json!({
            "cursor": self.position(),
            // Means nothing without a position.
            "truncated": is_cut && self.cursor.is_some(),
            "heartbeatMs": self.heartbeat.as_millis() as u64,
        });
        if !self.notify("active", active).await {
            return false;
        }
        self.repeated = missed.iter().map(|it| it.event_id.clone()).collect();
        for event in &missed {
            if !self.tell(event).await {
                return false;
            }
        }
        true
    }

    async fn tell(&mut self, event: &pb::TextEvent) -> bool {
        self.cursor = self.cursor.map(|it| it.max(event.timestamp_ms));
        let mut data = describe_message(event);
        if data.get("in").is_none() {
            data["in"] = Place::of(&event.scope).uri().into();
        }
        self.send(event.event_id.clone(), event.timestamp_ms, data)
            .await
    }

    async fn send(&self, id: String, time: i64, mut data: Value) -> bool {
        if self.agent.1 == super::Selection::Explicit {
            data["agent"] = json!(self.agent.0.member.agent);
            self.agent.qualify(&mut data);
        }
        let occurrence = json!({
            "eventId": id,
            "name": self.name,
            "timestamp": timestamp(time),
            "data": data,
            "cursor": self.position(),
        });
        self.notify("event", occurrence).await
    }

    fn position(&self) -> Option<String> {
        self.cursor.map(|it| it.to_string())
    }

    /// Whether the client is still there.
    async fn notify(&self, method: &str, params: Value) -> bool {
        let event = notification(&self.id, &format!("events/{method}"), params);
        self.sender
            .send((event, Some(self.retired.clone())))
            .await
            .is_ok()
    }
}

fn timestamp(ms: i64) -> String {
    let time = DateTime::from_timestamp_millis(ms).unwrap_or_default();
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_go_on_from_the_cursor() {
        let now = 10_000;
        assert_eq!(start(&json!({}), now), (now, false));
        assert_eq!(start(&json!({ "cursor": null }), now), (now, false));
        assert_eq!(start(&json!({ "cursor": "7000" }), now), (7_000, false));
        assert_eq!(start(&json!({ "cursor": "other" }), now), (now, true));
        let old = json!({ "cursor": "7000", "maxAgeMs": 1_000 });
        assert_eq!(start(&old, now), (9_000, true));
        let recent = json!({ "cursor": "7000", "maxAgeMs": 5_000 });
        assert_eq!(start(&recent, now), (7_000, false));
        let ever = json!({ "cursor": "7000", "maxAgeMs": u64::MAX });
        assert_eq!(start(&ever, now), (7_000, false));
    }

    #[test]
    fn times_are_written_as_the_extension_wants() {
        assert_eq!(timestamp(1_771_515_000_120), "2026-02-19T15:30:00.120Z");
    }
}
