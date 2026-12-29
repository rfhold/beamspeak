//! Private conversations, which need everyone in them to accept each other.

use beamspeak_protocol as pb;
use beamspeak_protocol::Body;

use crate::access::{Standing, User};
use crate::connection::{Refusal, now_ms, refuse};
use crate::consent;
use crate::people::{People, conversation};
use crate::talk::{Talker, or_unsaved};

/// In one conversation.
pub const MAX_PEOPLE: usize = 10;
/// How much of a name to give, or it would be easy to list everyone.
const MIN_SEARCH: usize = 2;
const MAX_FOUND: usize = 20;

/// The same for everyone, or this would tell who is a member.
fn no_contact<T>() -> Result<T, Refusal> {
    refuse(
        "contact_required",
        "you can only do that with contacts who also use this server",
    )
}

impl Talker {
    /// The conversation with these people, which may be new. `consent` as from
    /// someone who knows this server by `address`.
    pub async fn open_direct(
        &self,
        handles: &[String],
        consent: &[u8],
        address: &str,
    ) -> Result<pb::Direct, Refusal> {
        let directory = self.directory()?;
        if handles.len() >= MAX_PEOPLE {
            let message = format!("a conversation has room for {MAX_PEOPLE} people");
            return refuse("too_many_people", message);
        }
        let name = |handle: &str| handle.split('/').next().map(str::to_ascii_lowercase);
        let mut people = vec![self.principal()];
        for handle in handles {
            let found = or_unsaved(directory.find(handle).await)?;
            let Some(found) = found.filter(|it| self.shared.is_welcome(&it.user)) else {
                if name(handle) == name(&self.member.handle) {
                    let message = format!("you have no agent here called @{handle}");
                    return refuse("unknown_person", message);
                }
                return no_contact();
            };
            people.push(found);
        }
        if people.iter().all(|it| *it == people[0]) {
            return refuse("nobody_else", "name someone to write to");
        }
        let (scope, people) = conversation(people);
        if !consent.is_empty() {
            self.take_consent(&scope, &people, consent, address).await?;
        }
        if self.member.agent.is_some() && self.people(&scope).await?.is_empty() {
            // Only among one's own.
            if consent::accounts(&people).len() > 1 {
                return no_contact();
            }
        }
        self.check_contact(&scope, &people).await?;
        self.begin(directory, people.to_vec()).await
    }

    /// Keeps a conversation open for a while.
    pub async fn renew_consent(
        &self,
        scope: &str,
        consent: &[u8],
        address: &str,
    ) -> Result<(), Refusal> {
        self.check_entry(scope).await?;
        let people = self.people(scope).await?;
        self.take_consent(scope, &people, consent, address).await
    }

    async fn take_consent(
        &self,
        scope: &str,
        people: &People,
        sealed: &[u8],
        address: &str,
    ) -> Result<(), Refusal> {
        let shared = &self.shared;
        let now = now_ms() as u64;
        let is_here = |server: &str| server == address;
        let consent = consent::open(sealed, shared.config.issuers(), is_here, now);
        let accounts = consent::accounts(people);
        let directory = self.directory()?;
        for user in &accounts {
            let blocked = or_unsaved(directory.blocked(user).await)?;
            if accounts.iter().any(|it| blocked.contains(it)) {
                return no_contact();
            }
        }
        match consent {
            Some(consent) if shared.consents.give(scope, &accounts, &consent, now) => Ok(()),
            _ => no_contact(),
        }
    }

    /// Whether they may write to these people now.
    pub async fn check_contact(&self, scope: &str, people: &People) -> Result<(), Refusal> {
        let accounts = consent::accounts(people);
        if accounts.len() < 2 {
            return Ok(());
        }
        let directory = self.directory()?;
        let me = &self.member.user;
        if self.member.agent.is_some() {
            for user in accounts.iter().filter(|it| *it != me) {
                if !or_unsaved(directory.may_answer(scope, user, now_ms()).await)? {
                    return no_contact();
                }
            }
            return Ok(());
        }
        if !self.shared.consents.has(scope, now_ms() as u64) {
            return no_contact();
        }
        // Whoever writes to someone's agent wants an answer.
        if people.iter().any(|it| it.agent.is_some() && it.user != *me) {
            or_unsaved(directory.let_answer(scope, me, now_ms()).await)?;
        }
        Ok(())
    }

    /// Ends what these two may do together.
    pub async fn end_contact(&self, other: &User) -> Result<(), Refusal> {
        let (me, shared) = (&self.member.user, &self.shared);
        shared.consents.end(me, other, now_ms() as u64);
        let gone = {
            let mut hub = shared.hub.lock().unwrap();
            shared.calls.end_between(&hub, me, other);
            hub.end_calls(me, other)
        };
        shared.silence(gone);
        match &shared.directory {
            Some(directory) => or_unsaved(directory.end_answers(me, other).await),
            None => Ok(()),
        }
    }

    /// Whether others can find them by name.
    pub async fn set_discoverable(&self, on: bool) -> Result<(), Refusal> {
        let directory = self.directory()?;
        or_unsaved(directory.set_findable(&self.member.user, on).await)
    }

    pub async fn search(&self, text: &str) -> Result<(), Refusal> {
        let directory = self.directory()?;
        let me = &self.member.user;
        if self.shared.standing(me) == Standing::Outsider {
            return refuse("not_allowed", "guests cannot look for people");
        }
        let text = text.strip_prefix('@').unwrap_or(text).to_ascii_lowercase();
        if text.chars().count() < MIN_SEARCH {
            let message = format!("give at least {MIN_SEARCH} characters of a name");
            return refuse("too_short", message);
        }
        let mut people = Vec::new();
        for user in or_unsaved(directory.findable().await)? {
            if people.len() == MAX_FOUND {
                break;
            }
            let is_member = self.shared.standing(&user) != Standing::Outsider;
            let name = or_unsaved(directory.name(&user).await)?;
            let name = name.filter(|it| it.to_ascii_lowercase().starts_with(&text));
            let Some(handle) = name.filter(|_| is_member && user != *me) else {
                continue;
            };
            if !or_unsaved(directory.blocked(&user).await)?.contains(me) {
                let user = user.to_vec().into();
                people.push(pb::Person { user, handle });
            }
        }
        let found = Body::PeopleFound(pb::PeopleFound { people });
        self.member.outbox.send(0, found);
        Ok(())
    }
}
