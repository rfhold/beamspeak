//! What people and agents say, to whom, and who may read it.

use std::sync::Arc;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, MAX_TEXT_BYTES, Message};
use uuid::Uuid;

use crate::Shared;
use crate::connection::{Refusal, check_name, describe_keep, now_ms, parse_user, refuse};
use crate::contacts::MAX_PEOPLE;
use crate::files::{self, State};
use crate::history::{self, Keep};
use crate::hub::Member;
use crate::people::{DIRECT, Directory, People, Principal, is_inbox, is_private};

/// How many people one message can mention.
const MAX_MENTIONS: usize = 20;
/// Of an encrypted message, with what encryption adds.
const MAX_SEALED_TEXT: usize = 4608;
const MAX_SEALED_FILE: usize = 512;
/// How much of a message, and of the reason, goes into a report.
const MAX_QUOTE: usize = 2000;
const SUPPORT: &str = "https://beamspeak.io/support";
/// From a minute to ten years.
const KEEP_SECONDS: std::ops::RangeInclusive<u64> = 60..=10 * 366 * 24 * 60 * 60;

/// Someone who can say something, connected or not.
pub struct Talker {
    pub member: Member,
    pub shared: Arc<Shared>,
}

enum Content {
    Plain(String, Vec<pb::Attachment>),
    Sealed(Box<pb::SealedText>),
    Report(String, Vec<pb::Attachment>),
}

fn mentions(event: &pb::TextEvent) -> Vec<&str> {
    match &event.sealed {
        Some(sealed) => sealed.mentions.iter().map(String::as_str).collect(),
        None => pb::mentions(&event.text),
    }
}

fn check_sealed(sealed: &pb::SealedText) -> Result<(), Refusal> {
    let valid_key = |key: &pb::WrappedKey| {
        key.device.len() == 32 && key.prekey.len() == 32 && (1..=512).contains(&key.sealed.len())
    };
    let valid_handle = |(index, handle): (usize, &String)| {
        let valid = match handle.split_once('/') {
            Some((name, agent)) => pb::is_name(name) && pb::is_name(agent),
            None => pb::is_name(handle),
        };
        valid
            && !sealed.mentions[..index]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(handle))
    };
    // Descriptions of files come on top of the text.
    let most = match (sealed.format, sealed.files.len()) {
        (0 | 1, 0) => MAX_SEALED_TEXT,
        (1, files) if files <= 2 * pb::MAX_FILES => MAX_SEALED_TEXT + files * MAX_SEALED_FILE,
        _ => 0,
    };
    if sealed.session.len() != 32
        || sealed.device.len() != 32
        || sealed.signature.len() != 64
        || !(1..=8192).contains(&sealed.pass.len())
        || !(1..=most).contains(&sealed.message.len())
        || !sealed.files.iter().all(|it| it.len() == 16)
        || !(1..=499).contains(&sealed.keys.len())
        || !sealed.keys.iter().all(valid_key)
        || sealed.mentions.len() > MAX_PEOPLE
        || !sealed.mentions.iter().enumerate().all(valid_handle)
        || sealed.encoded_len() > 200 * 1024
    {
        return refuse("invalid_sealed_text", "invalid encrypted message");
    }
    Ok(())
}

impl Talker {
    /// Says something in a scope that they may use.
    pub async fn say(&self, scope: &str, text: String) -> Result<(), Refusal> {
        self.say_with(scope, text, Vec::new()).await
    }

    /// As [`Self::say`], with files that they have uploaded.
    pub async fn say_with(
        &self,
        scope: &str,
        text: String,
        files: Vec<pb::Attachment>,
    ) -> Result<(), Refusal> {
        if files.is_empty() || !text.is_empty() {
            check_text(&text)?;
        }
        self.shared.config.check_words(&text)?;
        files::check(&files, &self.shared.config)?;
        if !files.is_empty() {
            self.check_may_send()?;
        }
        if is_inbox(scope) {
            return refuse("not_allowed", "mention someone, or write to them");
        }
        self.deliver(scope, Content::Plain(text, files)).await
    }

    pub async fn say_sealed(&self, sealed: pb::SealedText) -> Result<(), Refusal> {
        check_sealed(&sealed)?;
        if !sealed.files.is_empty() {
            self.check_may_send()?;
        }
        self.deliver(&sealed.scope.clone(), Content::Sealed(Box::new(sealed)))
            .await
    }

    async fn deliver(&self, scope: &str, content: Content) -> Result<(), Refusal> {
        self.check_entry(scope).await?;
        let people = match is_private(scope) {
            true => Some(self.people(scope).await?),
            false => None,
        };
        if let Some(people) = &people
            && !matches!(content, Content::Report(..))
        {
            self.check_contact(scope, people).await?;
        }
        let human_direct = scope.starts_with(DIRECT)
            && people
                .as_ref()
                .is_some_and(|group| group.iter().all(|person| person.agent.is_none()));
        let (text, files, sealed) = match content {
            Content::Plain(..) if human_direct => {
                return refuse("encryption_required", "encrypt private messages");
            }
            Content::Sealed(_) if !human_direct => {
                return refuse(
                    "not_allowed",
                    "only private conversations between people accept encrypted messages",
                );
            }
            Content::Plain(text, files) | Content::Report(text, files) => (text, files, None),
            Content::Sealed(sealed) => (String::new(), Vec::new(), Some(sealed)),
        };
        let mut history = self.history(scope).await?;
        // The channel may be gone by now.
        self.check_entry(scope).await?;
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
            files,
            sealed,
            // Those whom it reaches elsewhere may not know the sender.
            user: user.to_vec().into(),
            alias: alias.clone(),
            handle: handle.clone(),
            ..Default::default()
        };
        let keep = history.as_mut().map(|it| it.keep()).unwrap_or_default();
        let keeps = keep.on;
        if let Some(letter) = &event.sealed {
            let until = letter.archive_until_ms;
            let matches = match (keeps, keep.seconds) {
                (false, _) => until == 0,
                (true, 0) => until == u64::MAX,
                (true, seconds) => until >= event.timestamp_ms as u64 + seconds * 1000,
            };
            if !matches {
                return refuse(
                    "keep_changed",
                    "message retention changed. Please send again.",
                );
            }
        }
        let claim = self.claim_files(&event).await?;
        let news = match history.as_mut().filter(|_| keeps) {
            // Locked until everyone has it, so that numbers arrive in order.
            Some(history) => match or_unsaved(history.add(event).await) {
                Ok(news) => news,
                Err(refusal) => {
                    // So that they can try again.
                    self.settle_files(claim, State::Upload).await;
                    return Err(refusal);
                }
            },
            None => vec![event],
        };
        let state = match news.last().filter(|_| keeps) {
            Some(event) => State::Sent(event.number),
            None => State::Brief,
        };
        self.settle_files(claim, state).await;
        let copy = news
            .last()
            .filter(|event| {
                event
                    .sealed
                    .as_ref()
                    .is_none_or(|it| !it.mentions.is_empty())
            })
            .cloned();
        or_unsaved(self.shared.announce(scope, news).await)?;
        let number = history.as_mut().filter(|_| keeps).map(|it| it.newest());
        if people.is_some()
            && let Some(number) = number
            && let Err(refusal) = self.read(scope, number).await
        {
            eprintln!("cannot remember what was read: {refusal:?}");
        }
        // Finish inbox copies before another device can erase the original.
        if let Some(copy) = copy {
            self.mention(copy, people).await;
        }
        drop(history);
        Ok(())
    }

    /// Copies a message to those it mentions. It has been said already, so
    /// failures are only for the log.
    async fn mention(&self, event: pb::TextEvent, people: Option<People>) {
        let (Some(directory), Some(histories)) = (&self.shared.directory, &self.shared.histories)
        else {
            return;
        };
        let handles = mentions(&event).into_iter().take(MAX_MENTIONS);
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
                    None => self.shared.since(&principal.user, &event.scope).is_some(),
                };
                if !may_read || principal == self.principal() || told.contains(&principal) {
                    return Ok(());
                }
                if self.is_blocked_by(directory, &principal.user).await? {
                    return Ok(());
                }
                told.push(principal.clone());
                let copy = pb::TextEvent {
                    scope: principal.inbox(),
                    origin: event.scope.clone(),
                    number: 0,
                    expires_ms: if event.sealed.is_some() {
                        event.expires_ms
                    } else {
                        0
                    },
                    ..event.clone()
                };
                let mut inbox = histories.open(&copy.scope, now_ms()).await?;
                let keep = inbox.keep().on
                    && copy
                        .sealed
                        .as_ref()
                        .is_none_or(|it| it.archive_until_ms != 0);
                let news = match keep {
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

    /// Erases a message, and the copies that those have whom it mentions.
    pub async fn erase(&self, scope: &str, number: u64) -> Result<(), Refusal> {
        let gone = || refuse("unknown_message", "that message is not there any more");
        if number < self.entry(scope).await? {
            return gone();
        }
        let (Some(histories), Some(mut history)) =
            (&self.shared.histories, self.history(scope).await?)
        else {
            return gone();
        };
        let Some(event) = or_unsaved(history.get(number, now_ms()).await)? else {
            return gone();
        };
        let is_own = event.user == self.member.user[..];
        if is_inbox(scope) || !is_own && (is_private(scope) || !self.is_owner()) {
            return refuse("not_allowed", "you cannot delete what others wrote here");
        }
        let erased = or_unsaved(history.erase_one(number, now_ms()).await)?;
        let news = erased.into_iter().collect();
        or_unsaved(self.shared.announce(scope, news).await)?;
        drop(history);
        self.shared.erase_files(&event).await;
        if mentions(&event).is_empty() {
            return Ok(());
        }
        // Those it mentions may have other names by now.
        let copies = async {
            for inbox in histories.scopes().await? {
                if is_inbox(&inbox) {
                    let mut copies = histories.open(&inbox, now_ms()).await?;
                    let is_copy = |it: &pb::TextEvent| it.event_id == event.event_id;
                    let erased = copies.erase(now_ms(), is_copy).await?;
                    self.shared.announce(&inbox, erased).await?;
                }
            }
            anyhow::Ok(())
        };
        or_unsaved(copies.await)
    }

    /// Remembers whether they want nothing to do with this user.
    pub async fn block(&self, user: [u8; 32], blocked: bool) -> Result<(), Refusal> {
        if user == self.member.user {
            return refuse("not_allowed", "you cannot block yourself");
        }
        let Some(directory) = &self.shared.directory else {
            return refuse("no_store", "this server cannot remember whom you block");
        };
        let me = &self.member.user;
        if !or_unsaved(directory.block(me, &user, blocked).await)? {
            return refuse("too_many_blocked", "you cannot block even more people");
        }
        if let Some(list) = or_unsaved(self.block_list().await)? {
            let hub = self.shared.hub.lock().unwrap();
            hub.tell_user(me, Body::BlockList(list));
        }
        if blocked {
            self.end_contact(&user).await?;
        }
        Ok(())
    }

    /// Remembers whether they want to be notified of a scope.
    pub async fn mute(&self, scope: &str, muted: bool) -> Result<(), Refusal> {
        if muted {
            self.check_entry(scope).await?;
        }
        let directory = self.directory()?;
        let me = &self.member.user;
        if !or_unsaved(directory.mute(me, scope, muted).await)? {
            return refuse("too_many_muted", "you cannot mute even more");
        }
        let list = Body::MuteList(self.mute_list().await?);
        self.shared.hub.lock().unwrap().tell_user(me, list);
        Ok(())
    }

    pub async fn mute_list(&self) -> Result<pb::MuteList, Refusal> {
        let muted = self.directory()?.muted(&self.member.user).await;
        let scopes = or_unsaved(muted)?.into_iter().collect();
        Ok(pb::MuteList { scopes })
    }

    /// Whom they have blocked, if this server can remember that.
    pub async fn block_list(&self) -> anyhow::Result<Option<pb::BlockList>> {
        let Some(directory) = &self.shared.directory else {
            return Ok(None);
        };
        let mut people = Vec::new();
        for user in directory.blocked(&self.member.user).await? {
            people.push(pb::Person {
                user: user.to_vec().into(),
                handle: directory.name(&user).await?.unwrap_or_default(),
            });
        }
        Ok(Some(pb::BlockList { people }))
    }

    async fn is_blocked_by(&self, directory: &Directory, user: &[u8; 32]) -> anyhow::Result<bool> {
        Ok(directory.blocked(user).await?.contains(&self.member.user))
    }

    /// Tells the server's owners about someone, in a conversation with them.
    pub async fn report(&self, report: pb::Report) -> Result<(), Refusal> {
        let nobody = || {
            let message = format!("nobody here can take reports, so please see {SUPPORT}");
            refuse("no_reports", message)
        };
        if self.member.handle.is_empty() {
            return nobody();
        }
        let Some(directory) = &self.shared.directory else {
            return nobody();
        };
        let since = self.entry(&report.scope).await?;
        let mut said = None;
        if report.number > 0
            && let Some(mut history) = self.history(&report.scope).await?
        {
            said = or_unsaved(history.get(report.number, now_ms()).await)?;
            said = said.filter(|it| it.number >= since);
            if said.is_none() {
                return refuse("unknown_message", "that message is not there any more");
            }
        }
        let user = parse_user(said.as_ref().map_or(&report.user, |it| &it.user))?;
        if user == self.member.user {
            return refuse("not_allowed", "you cannot report yourself");
        }

        let config = &self.shared.config;
        let mut owners = config.owners.clone();
        if let Some(members) = &config.members {
            owners.extend(members.users().1.into_keys());
        }
        let mut people = vec![self.principal()];
        for owner in owners {
            // Whoever it is about must not learn of it.
            let may_know = owner != user && owner != self.member.user;
            if may_know && or_unsaved(directory.name(&owner).await)?.is_some() {
                people.push(Principal::person(owner));
            }
        }
        people.truncate(MAX_PEOPLE);
        if people.len() == 1 {
            return nobody();
        }

        let name = or_unsaved(directory.name(&user).await)?;
        let who = match (name, &said) {
            (_, Some(event)) if !event.handle.is_empty() => format!("@{}", event.handle),
            (Some(name), _) => format!("@{name}"),
            (None, _) => format!("the user {}", crate::hex(&user)),
        };
        let origin = said.as_ref().map(|it| &it.origin);
        let scope = origin.filter(|it| !it.is_empty()).unwrap_or(&report.scope);
        let place = match is_private(scope) {
            true => "a private conversation".into(),
            false => format!("#{scope}"),
        };
        let short = |text: &str| text.trim().chars().take(MAX_QUOTE).collect::<String>();
        let mut text = format!("Report about {who} in {place}");
        let reason = short(&report.reason);
        if !reason.is_empty() {
            text += &format!("\n\nReason: {reason}");
        }
        let (quote, note) = match &said {
            Some(event) if event.sealed.is_none() => (short(&event.text), "They wrote"),
            _ => (short(&report.text), "They said, according to this report"),
        };
        if !quote.is_empty() {
            text += &format!("\n\n{note}:\n\n> {}", quote.replace('\n', "\n> "));
        }
        let shown = match &said {
            Some(said) if said.sealed.is_none() => said.files.clone(),
            Some(_) => report.files,
            None => Vec::new(),
        };
        if let Some(said) = &said {
            files::check_report(said, &shown)?;
        }
        let direct = self.begin(directory, people).await?;
        let files = match &said {
            Some(said) => self.copy_files(said, shown, &direct.scope).await?,
            None => Vec::new(),
        };
        self.deliver(&direct.scope, Content::Report(text, files))
            .await
    }

    /// Opens the conversation of these people, and tells them if it is new.
    pub async fn begin(
        &self,
        directory: &Directory,
        people: Vec<Principal>,
    ) -> Result<pb::Direct, Refusal> {
        let (scope, people, is_new) = or_unsaved(directory.open(people).await)?;
        let direct = self.describe_direct(&scope).await?;
        if is_new {
            let hub = self.shared.hub.lock().unwrap();
            hub.tell_people(&people, Body::Direct(direct.clone()));
        }
        Ok(direct)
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

    /// The first message that they may read in a scope, if they may be there.
    pub async fn entry(&self, scope: &str) -> Result<u64, Refusal> {
        check_name(scope)?;
        if !is_private(scope) {
            return match self.shared.since(&self.member.user, scope) {
                Some(since) => Ok(since),
                None => refuse("not_allowed", "you need an invite to that channel"),
            };
        }
        match self.people(scope).await?.contains(&self.principal()) {
            true => Ok(0),
            false => refuse("not_allowed", "that is private"),
        }
    }

    pub async fn check_entry(&self, scope: &str) -> Result<(), Refusal> {
        self.entry(scope).await.map(drop)
    }

    pub async fn describe_direct(&self, scope: &str) -> Result<pb::Direct, Refusal> {
        let directory = self.directory()?;
        let people = self.participants(&self.people(scope).await?).await?;
        let read = or_unsaved(directory.read(&self.principal(), scope).await)?;
        let history = self.history(scope).await?;
        Ok(pb::Direct {
            scope: scope.into(),
            people,
            newest: history.map_or(0, |mut it| it.newest()),
            read,
        })
    }

    async fn participants(&self, principals: &[Principal]) -> Result<Vec<pb::Person>, Refusal> {
        let directory = self.directory()?;
        let mut people = Vec::new();
        for principal in principals {
            people.push(pb::Person {
                user: principal.user.to_vec().into(),
                handle: or_unsaved(directory.handle(principal).await)?,
            });
        }
        Ok(people)
    }

    /// Each participant keeps their own read position.
    pub async fn refresh_handles(&self) -> Result<(), Refusal> {
        let directory = self.directory()?;
        for scope in or_unsaved(directory.talks(&self.principal()).await)? {
            let people = self.people(&scope).await?;
            let direct = pb::Direct {
                scope,
                people: self.participants(&people).await?,
                ..Default::default()
            };
            self.shared
                .hub
                .lock()
                .unwrap()
                .tell_people(&people, Body::Direct(direct));
        }
        Ok(())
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
