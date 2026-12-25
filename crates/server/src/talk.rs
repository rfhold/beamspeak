//! What people and agents say, to whom, and who may read it.

use std::sync::Arc;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, MAX_TEXT_BYTES};
use uuid::Uuid;

use crate::Shared;
use crate::connection::{Refusal, check_name, describe_keep, now_ms, refuse};
use crate::history::{self, Keep};
use crate::hub::Member;
use crate::people::{DIRECT, Directory, People, Principal, is_inbox, is_private};

/// In one conversation.
const MAX_PEOPLE: usize = 10;
/// How many people one message can mention.
const MAX_MENTIONS: usize = 20;
/// From a minute to ten years.
const KEEP_SECONDS: std::ops::RangeInclusive<u64> = 60..=10 * 366 * 24 * 60 * 60;

/// Someone who can say something, connected or not.
pub struct Talker {
    pub member: Member,
    pub shared: Arc<Shared>,
}

impl Talker {
    /// Says something in a scope that they may use.
    pub async fn say(&self, scope: &str, text: String) -> Result<(), Refusal> {
        check_text(&text)?;
        if is_inbox(scope) {
            return refuse("not_allowed", "mention someone, or write to them");
        }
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
            text,
            // Those whom it reaches elsewhere may not know the sender.
            user: user.to_vec().into(),
            alias: alias.clone(),
            handle: handle.clone(),
            ..Default::default()
        };
        let people = match is_private(scope) {
            true => Some(self.people(scope).await?),
            false => None,
        };
        let copy = event.clone();
        let keeps = history.as_mut().is_some_and(|it| it.keep().on);
        let news = match history.as_mut().filter(|_| keeps) {
            // Locked until everyone has it, so that numbers arrive in order.
            Some(history) => or_unsaved(history.add(event).await)?,
            None => vec![event],
        };
        {
            let hub = self.shared.hub.lock().unwrap();
            for event in news {
                match &people {
                    Some(people) => hub.tell_people(people, Body::TextEvent(event)),
                    None => hub.say(event),
                }
            }
        }
        let number = history.as_mut().filter(|_| keeps).map(|it| it.newest());
        drop(history);
        if people.is_some()
            && let Some(number) = number
            && let Err(refusal) = self.read(scope, number).await
        {
            eprintln!("cannot remember what was read: {refusal:?}");
        }
        self.mention(copy, people).await;
        Ok(())
    }

    /// Copies a message to those it mentions. It has been said already, so
    /// failures are only for the log.
    async fn mention(&self, event: pb::TextEvent, people: Option<People>) {
        let (Some(directory), Some(histories)) = (&self.shared.directory, &self.shared.histories)
        else {
            return;
        };
        let handles = pb::mentions(&event.text).into_iter().take(MAX_MENTIONS);
        let mut told = Vec::new();
        for handle in handles {
            let copied = async {
                let mut found = directory.find(handle).await?;
                // "@ann/bob" may also stand for either of two people.
                if found.is_none()
                    && let Some((person, _)) = handle.split_once('/')
                {
                    found = directory.find(person).await?;
                }
                let Some(principal) = found else {
                    return Ok(());
                };
                let may_read = match &people {
                    Some(people) => people.contains(&principal),
                    None => self.shared.config.is_welcome(&principal.user),
                };
                if !may_read || principal == self.principal() || told.contains(&principal) {
                    return Ok(());
                }
                told.push(principal.clone());
                let copy = pb::TextEvent {
                    scope: principal.inbox(),
                    origin: event.scope.clone(),
                    ..event.clone()
                };
                let mut inbox = histories.open(&copy.scope, now_ms()).await?;
                let news = match inbox.keep().on {
                    true => inbox.add(copy).await?,
                    false => vec![copy],
                };
                let hub = self.shared.hub.lock().unwrap();
                for copy in news {
                    hub.tell_people(std::slice::from_ref(&principal), Body::TextEvent(copy));
                }
                anyhow::Ok(())
            };
            if let Err(err) = copied.await {
                eprintln!("cannot copy a message to {handle}: {err:#}");
            }
        }
    }

    /// Remembers what they have read of a conversation.
    pub async fn read(&self, scope: &str, number: u64) -> Result<(), Refusal> {
        self.check_entry(scope).await?;
        if !scope.starts_with(DIRECT) {
            return refuse("not_allowed", "that is not a conversation");
        }
        let me = self.principal();
        or_unsaved(self.directory()?.set_read(&me, scope, number).await)?;
        let scope = scope.into();
        let event = Body::DirectRead(pb::DirectRead { scope, number });
        let hub = self.shared.hub.lock().unwrap();
        hub.tell_people(&[me], event);
        Ok(())
    }

    pub fn principal(&self) -> Principal {
        self.member.principal()
    }

    pub fn directory(&self) -> Result<&Directory, Refusal> {
        match &self.shared.directory {
            None => refuse("no_store", "this server has nowhere to keep conversations"),
            Some(_) if self.member.handle.is_empty() => {
                refuse("no_handle", "you need an account with a name for that")
            }
            Some(directory) => Ok(directory),
        }
    }

    /// Who may enter a private scope.
    pub async fn people(&self, scope: &str) -> Result<People, Refusal> {
        or_unsaved(self.directory()?.people(scope).await)
    }

    /// Whether they may be in this scope.
    pub async fn check_entry(&self, scope: &str) -> Result<(), Refusal> {
        check_name(scope)?;
        if is_private(scope) && !self.people(scope).await?.contains(&self.principal()) {
            return refuse("not_allowed", "that is private");
        }
        Ok(())
    }

    /// The conversation with these people, which may be new.
    pub async fn open_direct(&self, handles: &[String]) -> Result<pb::Direct, Refusal> {
        let directory = self.directory()?;
        if handles.len() >= MAX_PEOPLE {
            let message = format!("a conversation has room for {MAX_PEOPLE} people");
            return refuse("too_many_people", message);
        }
        let mut people = vec![self.principal()];
        for handle in handles {
            let found = or_unsaved(directory.find(handle).await)?;
            let found = found.filter(|it| self.shared.config.is_welcome(&it.user));
            let Some(found) = found else {
                let message = format!("nobody here goes by @{handle}");
                return refuse("unknown_person", message);
            };
            people.push(found);
        }
        if people.iter().all(|it| *it == people[0]) {
            return refuse("nobody_else", "name someone to write to");
        }
        let (scope, people, is_new) = or_unsaved(directory.open(people).await)?;
        let direct = self.describe_direct(&scope).await?;
        if is_new {
            let hub = self.shared.hub.lock().unwrap();
            hub.tell_people(&people, Body::Direct(direct.clone()));
        }
        Ok(direct)
    }

    pub async fn describe_direct(&self, scope: &str) -> Result<pb::Direct, Refusal> {
        let directory = self.directory()?;
        let mut people = Vec::new();
        for principal in &*self.people(scope).await? {
            people.push(pb::Person {
                user: principal.user.to_vec().into(),
                handle: or_unsaved(directory.handle(principal).await)?,
            });
        }
        let read = or_unsaved(directory.read(&self.principal(), scope).await)?;
        let history = self.history(scope).await?;
        let scope = scope.into();
        Ok(pb::Direct {
            scope,
            people,
            newest: history.map_or(0, |mut it| it.newest()),
            read,
        })
    }

    pub async fn directs(&self) -> Result<Vec<pb::Direct>, Refusal> {
        let mut directs = Vec::new();
        for scope in or_unsaved(self.directory()?.talks(&self.principal()).await)? {
            let direct = self.describe_direct(&scope).await?;
            // Opening one may have failed halfway.
            if !direct.people.is_empty() {
                directs.push(direct);
            }
        }
        Ok(directs)
    }

    /// Has a scope that they are in keep messages like this.
    pub async fn keep(&self, update: pb::KeepPublish) -> Result<(), Refusal> {
        let pb::KeepPublish {
            scope,
            keep,
            seconds,
        } = update;
        // Whoever is in a private one may decide.
        let is_private = is_private(&scope);
        if !is_private && !self.is_owner() {
            return refuse("not_allowed", "only the server's owners may do that");
        }
        if seconds != 0 && !KEEP_SECONDS.contains(&seconds) {
            return refuse("invalid_limit", "that is too short or too long");
        }
        let Some(mut history) = self.history(&scope).await? else {
            return refuse("no_store", "this server has nowhere to keep messages");
        };
        let shared = Arc::clone(&self.shared);
        // Goes on even if the client leaves.
        let change = tokio::spawn(async move {
            let seconds = if keep { seconds } else { 0 };
            let keep = Keep { on: keep, seconds };
            let result = history.set_keep(keep, now_ms()).await;
            let event = describe_keep(&scope, &mut history);
            let may =
                |it: &Member| is_private || it.agent.is_none() && shared.config.is_owner(&it.user);
            shared.hub.lock().unwrap().tell_keep(&event, may);
            result
        });
        or_unsaved(change.await.map_err(Into::into).flatten())
    }

    /// `None` if this server cannot keep messages.
    pub async fn history(&self, scope: &str) -> Result<Option<history::Open>, Refusal> {
        match &self.shared.histories {
            Some(histories) => or_unsaved(histories.open(scope, now_ms()).await).map(Some),
            None => Ok(None),
        }
    }

    /// Agents never are, whoever they belong to.
    pub fn is_owner(&self) -> bool {
        self.member.agent.is_none() && self.shared.config.is_owner(&self.member.user)
    }
}

pub fn or_unsaved<T>(result: anyhow::Result<T>) -> Result<T, Refusal> {
    result.or_else(|err| {
        eprintln!("cannot use the message store: {err:#}");
        refuse("not_saved", "the server cannot reach its stored messages")
    })
}

pub fn check_text(text: &str) -> Result<(), Refusal> {
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        let message = format!("text must be 1 to {MAX_TEXT_BYTES} bytes long");
        return refuse("invalid_text", message);
    }
    Ok(())
}
