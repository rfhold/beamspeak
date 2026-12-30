//! What agents can read, and where it is.

use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

use beamspeak_protocol as pb;
use beamspeak_tower::{CHANNEL, LAYOUT};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};

use super::{Agent, Failure, bodies, invalid};
use crate::access::Standing;
use crate::connection::now_ms;
use crate::history::Keep;
use crate::hub::Member;
use crate::people::{DIRECT, is_private, parse_user};
use crate::talk::{Talker, or_unsaved};

const SCHEME: &str = "beamspeak://";
const PLAIN: AsciiSet = NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// URI, name, title and description.
pub const TEMPLATES: [(&str, &str, &str, &str); 4] = [
    (
        "beamspeak://agents/{agent}/{+path}",
        "agent-resource",
        "Agent resource",
        "Use any resource path as this agent, for example mentions or directs.",
    ),
    (
        "beamspeak://channels/{channel}{?before}",
        "channel",
        "Channel",
        "What was said in a channel, latest page first, who can be seen there, and how long \
         messages are kept. `before` is the number of a message, for older ones.",
    ),
    (
        "beamspeak://directs/{conversation}{?before}",
        "direct",
        "Private conversation",
        "What was said in a private conversation that you are in, with one or more people.",
    ),
    (
        "beamspeak://mentions{?before}",
        "mentions",
        "Mentions",
        "Messages that mention you, from anywhere, and where to answer.",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Me,
    People,
    Channels,
    Channel(String),
    Directs,
    /// By the last part of its scope.
    Direct(String),
    Mentions,
    Tower,
    /// Of its body in the tower.
    Surroundings,
}

impl Place {
    /// Also the message before which to read.
    pub fn parse(uri: &str) -> Option<(Self, Option<u64>)> {
        let rest = uri.strip_prefix(SCHEME)?;
        let (path, before) = match rest.split_once('?') {
            Some((path, query)) => (path, Some(query.strip_prefix("before=")?.parse().ok()?)),
            None => (rest, None),
        };
        let place = match path.split_once('/') {
            None => match path {
                "me" => Self::Me,
                "people" => Self::People,
                "channels" => Self::Channels,
                "directs" => Self::Directs,
                "mentions" => Self::Mentions,
                "tower" => Self::Tower,
                "surroundings" => Self::Surroundings,
                _ => return None,
            },
            Some(("channels", name)) => {
                let name = percent_decode_str(name).decode_utf8().ok()?;
                crate::connection::check_name(&name).ok()?;
                // Those have places of their own.
                (!is_private(&name)).then(|| Self::Channel(name.into()))?
            }
            Some(("directs", id)) => {
                parse_user(id)?;
                Self::Direct(id.into())
            }
            Some(_) => return None,
        };
        let has_pages = matches!(place, Self::Channel(_) | Self::Direct(_) | Self::Mentions);
        (has_pages || before.is_none()).then_some((place, before))
    }

    pub fn of(scope: &str) -> Self {
        match scope.strip_prefix(DIRECT) {
            Some(id) => Self::Direct(id.into()),
            None if is_private(scope) => Self::Mentions,
            None => Self::Channel(scope.into()),
        }
    }

    pub fn uri(&self) -> String {
        let path = match self {
            Self::Me => "me".into(),
            Self::People => "people".into(),
            Self::Channels => "channels".into(),
            Self::Channel(name) => format!("channels/{}", utf8_percent_encode(name, &PLAIN)),
            Self::Directs => "directs".into(),
            Self::Direct(id) => format!("directs/{id}"),
            Self::Mentions => "mentions".into(),
            Self::Tower => "tower".into(),
            Self::Surroundings => "surroundings".into(),
        };
        format!("{SCHEME}{path}")
    }

    /// Where its messages are, for this agent.
    pub fn scope(&self, member: &Member) -> Option<String> {
        match self {
            Self::Channel(name) => Some(name.clone()),
            Self::Direct(id) => Some(format!("{DIRECT}{id}")),
            Self::Mentions => Some(member.principal().inbox()),
            _ => None,
        }
    }

    /// Whether the server tells when it changes.
    pub fn has_news(&self) -> bool {
        !matches!(self, Self::Me | Self::People | Self::Tower)
    }
}

impl Agent {
    pub async fn may_read(&self, place: &Place) -> Result<bool, Failure> {
        // Everyone in 3D is there, and nobody else.
        if *place == Place::Channel(CHANNEL.into()) && self.has_tower() {
            return Ok(false);
        }
        if matches!(place, Place::Tower | Place::Surroundings) {
            return Ok(self.has_tower());
        }
        match place.scope(&self.0.member) {
            None => Ok(true),
            Some(scope) => Ok(match self.0.check_entry(&scope).await {
                Ok(()) => true,
                Err(refusal) if refusal.code == "not_allowed" => false,
                Err(refusal) => return Err(refusal.into()),
            }),
        }
    }

    pub fn has_tower(&self) -> bool {
        let Talker { member, shared } = &self.0;
        let hub = shared.hub.lock().unwrap();
        // Guests of a channel see nothing else.
        let is_guest = shared.standing(&member.user) == Standing::Outsider;
        !is_guest && hub.object(CHANNEL, LAYOUT).is_some()
    }

    pub async fn resources(&self) -> Result<Vec<Value>, Failure> {
        let describe = |place: Place, name: &str, title: String, description: &str| {
            json!({
                "uri": place.uri(),
                "name": name,
                "title": title,
                "description": description,
                "mimeType": "application/json",
            })
        };
        let fixed = [
            (
                Place::Me,
                "me",
                "You",
                "Your handle, and whose agent you are.",
            ),
            (
                Place::Mentions,
                "mentions",
                "Mentions",
                "Messages that mention you.",
            ),
            (
                Place::People,
                "people",
                "People",
                "Who is in voice in the channels, or near them in the tower. Nobody sees who \
                 else reads along.",
            ),
            (
                Place::Channels,
                "channels",
                "Channels",
                "The channels of this server that you may enter.",
            ),
            (
                Place::Directs,
                "directs",
                "Private conversations",
                "Those you are in. Listen to this to hear of all of them, new ones too.",
            ),
        ];
        let mut resources: Vec<_> = fixed
            .into_iter()
            .map(|(place, name, title, description)| {
                describe(place, name, title.into(), description)
            })
            .collect();
        if self.has_tower() {
            resources.extend([
                describe(
                    Place::Tower,
                    "tower",
                    "Tower".into(),
                    "The floors, servers and channels of the 3D tower, and who is where.",
                ),
                describe(
                    Place::Surroundings,
                    "surroundings",
                    "Surroundings".into(),
                    "While you are in the tower: where you are, what you are doing, who is in \
                     earshot, and what they said. Listen to this to hear them.",
                ),
            ]);
        }
        for channel in self.channels() {
            let title = format!("#{channel}");
            let name = format!("channel {channel}");
            let place = Place::Channel(channel);
            resources.push(describe(place, &name, title, "What was said there."));
        }
        for direct in self.0.directs().await? {
            let title = self.others(&direct).join(", ");
            let name = format!("conversation with {title}");
            let place = Place::of(&direct.scope);
            resources.push(describe(place, &name, title, "A private conversation."));
        }
        Ok(resources)
    }

    /// Those that its person may enter.
    pub(super) fn channels(&self) -> Vec<String> {
        let Talker { member, shared } = &self.0;
        let hub = shared.hub.lock().unwrap();
        let list = shared.channel_list(&hub, &member.user);
        list.channels.into_iter().map(|it| it.name).collect()
    }

    /// Whether it may still listen at these places.
    pub fn may_stay<'a>(&self, mut places: impl Iterator<Item = &'a Place>) -> bool {
        let Talker { member, shared } = &self.0;
        let may_stay = |place: &Place| match place {
            // One that was deleted is gone, even if anyone may make it again.
            Place::Channel(name) => {
                shared.since(&member.user, name).is_some()
                    && shared.agents.listens(&member.principal(), name)
            }
            _ => true,
        };
        shared.is_welcome(&member.user) && places.all(may_stay)
    }

    /// Everyone in a conversation but this agent.
    fn others(&self, direct: &pb::Direct) -> Vec<String> {
        let handles = direct.people.iter().map(|it| format!("@{}", it.handle));
        let own = format!("@{}", self.0.member.handle);
        handles.filter(|it| *it != own).collect()
    }

    pub async fn read(&self, uri: &str) -> Result<Value, Failure> {
        let place = Place::parse(uri);
        let Some((place, before)) = place else {
            return invalid(format!("there is no resource {uri}"));
        };
        if !self.may_read(&place).await? {
            return invalid(format!("there is no resource {uri}"));
        }
        let handles = |channel: &str| {
            let hub = self.0.shared.hub.lock().unwrap();
            let mut handles = hub.handles(channel);
            handles.sort();
            handles.dedup();
            handles
        };
        let at = |handles: Vec<String>| -> Vec<_> {
            handles.into_iter().map(|it| format!("@{it}")).collect()
        };
        let mut content = match &place {
            Place::Me => {
                let handle = &self.0.member.handle;
                let person = handle.split_once('/').map_or("", |(name, _)| name);
                return Ok(json!({
                    "handle": format!("@{handle}"),
                    "person": format!("@{person}"),
                }));
            }
            Place::People => {
                let mut people: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for channel in self.channels() {
                    for handle in handles(&channel) {
                        let place = people.entry(format!("@{handle}")).or_default();
                        place.push(channel.clone());
                    }
                }
                let people = people
                    .into_iter()
                    .map(|(handle, channels)| json!({ "handle": handle, "channels": channels }));
                return Ok(json!({ "people": people.collect::<Vec<_>>() }));
            }
            Place::Channels => {
                let channels = self.channels().into_iter().map(|channel| {
                    let present = at(handles(&channel));
                    let uri = Place::Channel(channel.clone()).uri();
                    json!({ "channel": channel, "uri": uri, "present": present })
                });
                return Ok(json!({ "channels": channels.collect::<Vec<_>>() }));
            }
            Place::Directs => {
                let directs = self.0.directs().await?;
                let directs = directs.iter().map(
                    |it| json!({ "with": self.others(it), "uri": Place::of(&it.scope).uri() }),
                );
                return Ok(json!({ "conversations": directs.collect::<Vec<_>>() }));
            }
            Place::Channel(name) => json!({ "channel": name, "present": at(handles(name)) }),
            Place::Direct(id) => {
                let direct = self.0.describe_direct(&format!("{DIRECT}{id}")).await?;
                json!({ "with": self.others(&direct) })
            }
            Place::Mentions => json!({}),
            Place::Tower => match bodies::tower(&self.0.shared) {
                Some(tower) => return Ok(tower),
                None => return invalid("this server has no tower"),
            },
            Place::Surroundings => {
                let principal = self.0.member.principal();
                return Ok(bodies::surroundings(&self.0.shared, &principal));
            }
        };
        let scope = place.scope(&self.0.member).unwrap_or_default();
        let mut keep = Keep::default();
        let mut messages = Vec::new();
        let mut more = false;
        let since = self.0.entry(&scope).await?;
        if let Some(mut history) = self.0.history(&scope).await? {
            keep = history.keep();
            let page = history
                .page(since, 0, before.unwrap_or_default(), now_ms())
                .await;
            (messages, more) = or_unsaved(page)?;
        }
        let older = messages.first().filter(|_| more).map(|it| it.number);
        messages.retain(|it| !it.erased && !it.missed_call);
        if before.is_none() {
            // What was said while nothing was kept.
            let agents = &self.0.shared.agents;
            messages.extend(agents.heard(&self.0.member.principal(), &scope));
            messages.sort_by_key(|it| it.timestamp_ms);
        }
        content["kept"] = describe_keep(keep).into();
        content["messages"] = messages.iter().map(describe_message).collect();
        if let Some(number) = older {
            content["older"] = format!("{}?before={number}", place.uri()).into();
        }
        Ok(content)
    }
}

fn describe_keep(keep: Keep) -> String {
    match keep {
        Keep { on: false, .. } => "messages are not kept; listen to hear them".into(),
        Keep { seconds: 0, .. } => "for good".into(),
        Keep { seconds, .. } => match seconds / (24 * 60 * 60) {
            0 => format!("{seconds} seconds"),
            1 => "1 day".into(),
            days => format!("{days} days"),
        },
    }
}

pub fn describe_time(ms: i64) -> String {
    httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64))
}

pub fn describe_message(event: &pb::TextEvent) -> Value {
    let mut message = json!({ "time": describe_time(event.timestamp_ms), "text": event.text });
    if !event.files.is_empty() {
        message["files"] = event.files.iter().map(crate::files::describe).collect();
    }
    if event.handle.is_empty() {
        // Anyone may call themselves that.
        message["name"] = event.alias.clone().into();
    } else {
        message["from"] = format!("@{}", event.handle).into();
    }
    if event.number > 0 {
        message["number"] = event.number.into();
    }
    if !event.origin.is_empty() {
        message["in"] = Place::of(&event.origin).uri().into();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_addresses() {
        let id = "ab".repeat(32);
        for place in [
            Place::Me,
            Place::Channels,
            Place::Channel("off topic/ü?".into()),
            Place::Direct(id),
            Place::Mentions,
            Place::Tower,
            Place::Surroundings,
        ] {
            assert_eq!(Place::parse(&place.uri()), Some((place, None)));
        }
        let page = Place::parse("beamspeak://mentions?before=7");
        assert_eq!(page, Some((Place::Mentions, Some(7))));
        for uri in [
            "https://channels",
            "beamspeak://channels/",
            "beamspeak://channels/direct%2Fab",
            "beamspeak://channels/inbox/ab",
            "beamspeak://directs/ab",
            "beamspeak://channels?before=1",
            "beamspeak://mentions?after=1",
        ] {
            assert_eq!(Place::parse(uri), None, "{uri}");
        }
    }
}
