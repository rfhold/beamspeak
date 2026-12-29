//! Who can be mentioned and written to, and the conversations among them.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use beamspeak_store::{ABSENT, ATTEMPTS, Store};
use sha2::{Digest, Sha256};

use crate::hex;

pub const DIRECT: &str = "direct/";
pub const INBOX: &str = "inbox/";
/// How many conversations to remember without asking the store.
const MAX_KNOWN: usize = 1000;
/// How many people one can block.
const MAX_BLOCKED: usize = 500;
/// How long someone else's agent may answer after one has written to it.
const ANSWER_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// What those are called whose account is gone.
const NOBODY: &str = "(no account)";

/// Someone with a handle: a person, or an agent of theirs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Principal {
    pub user: [u8; 32],
    /// In lower case.
    pub agent: Option<String>,
}

/// Everyone in a conversation, in order.
pub type People = Arc<Vec<Principal>>;

/// Whether only some people may enter this scope.
pub fn is_private(scope: &str) -> bool {
    scope.starts_with(DIRECT) || is_inbox(scope)
}

pub fn is_inbox(scope: &str) -> bool {
    scope.starts_with(INBOX)
}

impl Principal {
    pub fn person(user: [u8; 32]) -> Self {
        Self { user, agent: None }
    }

    /// Where messages go that mention them.
    pub fn inbox(&self) -> String {
        format!("{INBOX}{}", self.key())
    }

    /// As a part of keys and scopes.
    fn key(&self) -> String {
        match &self.agent {
            None => hex(&self.user),
            Some(agent) => format!("{}-{agent}", hex(&self.user)),
        }
    }

    fn parse(key: &str) -> Option<Self> {
        let (user, agent) = match key.split_once('-') {
            Some((user, agent)) => (user, Some(agent.to_string())),
            None => (key, None),
        };
        let user = parse_user(user)?;
        Some(Self { user, agent })
    }
}

pub fn parse_user(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut user = [0; 32];
    for (index, byte) in user.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(user)
}

/// The scope of the conversation that these people have, or would have.
pub fn conversation(mut people: Vec<Principal>) -> (String, People) {
    people.sort();
    people.dedup();
    let id = hex(&Sha256::digest(list(&people)));
    (format!("{DIRECT}{id}"), Arc::new(people))
}

fn list(people: &[Principal]) -> String {
    let keys: Vec<_> = people.iter().map(Principal::key).collect();
    keys.join(" ")
}

fn id_of(scope: &str) -> &str {
    scope.strip_prefix(DIRECT).unwrap_or_default()
}

/// So that one entry stays small.
const MAX_MUTED: usize = 500;

/// What the server remembers about people, even while they are away.
pub struct Directory {
    store: Store,
    /// By scope. Who is in one never changes.
    known: Mutex<HashMap<String, People>>,
}

impl Directory {
    pub fn new(store: Store) -> Self {
        let known = Mutex::default();
        Self { store, known }
    }

    /// Remembers the name that a user has now.
    pub async fn meet(&self, user: &[u8; 32], name: &str) -> Result<bool> {
        let person = format!("person.{}", hex(user));
        let handle = format!("handle.{}", name.to_ascii_lowercase());
        let mut renamed = false;
        for (key, value) in [(person, name.to_string()), (handle, hex(user))] {
            let previous = self.text(&key).await?;
            if previous.as_ref() != Some(&value) {
                renamed |= key.starts_with("person.") && previous.is_some();
                self.store.set(&key, value.as_bytes()).await?;
            }
        }
        Ok(renamed)
    }

    /// Remembers an agent, so that others can mention it.
    pub async fn meet_agent(&self, principal: &Principal) -> Result<bool> {
        let key = format!("agent.{}", principal.key());
        if let Some(entry) = self.store.get(&key).await? {
            return Ok(entry.value.is_empty());
        }
        self.store.put(&key, b"", ABSENT, None).await?;
        self.active_agent(principal).await
    }

    pub async fn active_agent(&self, principal: &Principal) -> Result<bool> {
        let key = format!("agent.{}", principal.key());
        Ok(self
            .store
            .get(&key)
            .await?
            .is_some_and(|e| e.value.is_empty()))
    }

    pub async fn agent_names(&self, user: &[u8; 32]) -> Result<Vec<String>> {
        let prefix = format!("agent.{}-", hex(user));
        let mut names = Vec::new();
        for key in self.store.keys("agent").await? {
            if let Some(name) = key.strip_prefix(&prefix)
                && self
                    .store
                    .get(&key)
                    .await?
                    .is_some_and(|e| e.value.is_empty())
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub async fn change_agent(&self, principal: &Principal, delete: bool) -> Result<bool> {
        let key = format!("agent.{}", principal.key());
        if delete {
            if !self.active_agent(principal).await? {
                return Ok(false);
            }
            self.store.set(&key, b"retired").await?;
            Ok(true)
        } else {
            Ok(self.store.put(&key, b"", ABSENT, None).await?.is_some())
        }
    }

    async fn text(&self, key: &str) -> Result<Option<String>> {
        let entry = self.store.get(key).await?;
        let text = entry.map(|it| String::from_utf8(it.value));
        text.transpose()
            .with_context(|| format!("{key} is damaged"))
    }

    /// Whom a handle belongs to, if they were ever here.
    pub async fn find(&self, handle: &str) -> Result<Option<Principal>> {
        let (name, agent) = match handle.split_once('/') {
            Some((name, agent)) => (name, Some(agent.to_ascii_lowercase())),
            None => (handle, None),
        };
        let names = [Some(name), agent.as_deref()];
        if !names.into_iter().flatten().all(beamspeak_protocol::is_name) {
            return Ok(None);
        }
        let key = format!("handle.{}", name.to_ascii_lowercase());
        let Some(user) = self.text(&key).await?.as_deref().and_then(parse_user) else {
            return Ok(None);
        };
        // Someone else may have had it before.
        let current = self.name(&user).await?;
        if !current.is_some_and(|it| it.eq_ignore_ascii_case(name)) {
            return Ok(None);
        }
        let principal = Principal { user, agent };
        if principal.agent.is_some() && !self.active_agent(&principal).await? {
            return Ok(None);
        }
        Ok(Some(principal))
    }

    pub async fn name(&self, user: &[u8; 32]) -> Result<Option<String>> {
        self.text(&format!("person.{}", hex(user))).await
    }

    /// What they are called now.
    pub async fn handle(&self, principal: &Principal) -> Result<String> {
        let Some(name) = self.name(&principal.user).await? else {
            return Ok(NOBODY.into());
        };
        Ok(match &principal.agent {
            Some(agent) => format!("{name}/{agent}"),
            None => name,
        })
    }

    /// Whom a user has blocked.
    pub async fn blocked(&self, user: &[u8; 32]) -> Result<BTreeSet<[u8; 32]>> {
        let list = self.text(&format!("block.{}", hex(user))).await?;
        let list = list.unwrap_or_default();
        Ok(list.split_whitespace().filter_map(parse_user).collect())
    }

    /// Returns whether there was room for one more.
    pub async fn block(&self, user: &[u8; 32], other: &[u8; 32], blocked: bool) -> Result<bool> {
        let key = format!("block.{}", hex(user));
        for _ in 0..ATTEMPTS {
            let revision = self.store.get(&key).await?;
            let revision = revision.map_or(ABSENT, |it| it.revision);
            let mut list = self.blocked(user).await?;
            let changed = match blocked {
                true => list.insert(*other),
                false => list.remove(other),
            };
            if !changed {
                return Ok(true);
            }
            if list.len() > MAX_BLOCKED {
                return Ok(false);
            }
            let list: Vec<_> = list.iter().map(|it| hex(it)).collect();
            let list = list.join(" ");
            let put = self.store.put(&key, list.as_bytes(), revision, None);
            if put.await?.is_some() {
                return Ok(true);
            }
        }
        bail!("{key} keeps changing")
    }

    /// The scopes of which a user wants no notifications.
    pub async fn muted(&self, user: &[u8; 32]) -> Result<BTreeSet<String>> {
        let entry = self.store.get(&format!("muted.{}", hex(user))).await?;
        let scopes = entry.map(|it| serde_json::from_slice(&it.value));
        Ok(scopes.transpose()?.unwrap_or_default())
    }

    /// Returns whether there was room for one more.
    pub async fn mute(&self, user: &[u8; 32], scope: &str, muted: bool) -> Result<bool> {
        let key = format!("muted.{}", hex(user));
        for _ in 0..ATTEMPTS {
            let revision = self.store.get(&key).await?;
            let revision = revision.map_or(ABSENT, |it| it.revision);
            let mut scopes = self.muted(user).await?;
            let changed = match muted {
                true => scopes.insert(scope.into()),
                false => scopes.remove(scope),
            };
            if !changed {
                return Ok(true);
            }
            if scopes.len() > MAX_MUTED {
                return Ok(false);
            }
            let value = serde_json::to_vec(&scopes)?;
            let put = self.store.put(&key, &value, revision, None);
            if put.await?.is_some() {
                return Ok(true);
            }
        }
        bail!("{key} keeps changing")
    }

    async fn delete(&self, key: &str) -> Result<()> {
        if let Some(entry) = self.store.get(key).await? {
            self.store.delete(key, entry.revision).await?;
        }
        Ok(())
    }

    /// Forgets a user and their agents. Others keep their conversations.
    pub async fn forget(&self, user: &[u8; 32]) -> Result<()> {
        let id = hex(user);
        for kind in ["agent", "talk"] {
            let start = format!("{kind}.{id}");
            for key in self.store.keys(kind).await? {
                if key.starts_with(&start) {
                    self.delete(&key).await?;
                }
            }
        }
        for key in self.store.keys("answers").await? {
            if key.ends_with(&id) {
                self.delete(&key).await?;
            }
        }
        self.set_findable(user, false).await?;
        self.delete(&format!("block.{id}")).await?;
        self.delete(&format!("muted.{id}")).await?;
        for key in self.store.keys("block").await? {
            if let Some(other) = key.strip_prefix("block.").and_then(parse_user) {
                self.block(&other, user, false).await?;
            }
        }
        if let Some(name) = self.name(user).await? {
            let handle = format!("handle.{}", name.to_ascii_lowercase());
            if self.text(&handle).await?.as_ref() == Some(&id) {
                self.delete(&handle).await?;
            }
        }
        self.delete(&format!("person.{id}")).await
    }

    /// The conversation of these people, and whether it is new.
    pub async fn open(&self, people: Vec<Principal>) -> Result<(String, People, bool)> {
        let (scope, people) = conversation(people);
        let id = id_of(&scope);
        let place = format!("direct.{id}");
        let is_new = self.store.get(&place).await?.is_none();
        if is_new {
            // The conversation itself comes last, so that a failure before that
            // is made good next time.
            for person in people.iter() {
                let key = format!("talk.{}.{id}", person.key());
                self.store.set(&key, b"").await?;
            }
            self.store.set(&place, list(&people).as_bytes()).await?;
        }
        Ok((scope, people, is_new))
    }

    /// Who may enter a private scope. Nobody if there is no such.
    pub async fn people(&self, scope: &str) -> Result<People> {
        if let Some(key) = scope.strip_prefix(INBOX) {
            return Ok(Arc::new(Principal::parse(key).into_iter().collect()));
        }
        if let Some(people) = self.known.lock().unwrap().get(scope) {
            return Ok(Arc::clone(people));
        }
        let id = scope.strip_prefix(DIRECT).unwrap_or_default();
        if parse_user(id).is_none() {
            return Ok(People::default());
        }
        let Some(list) = self.text(&format!("direct.{id}")).await? else {
            return Ok(People::default());
        };
        let people: Option<Vec<_>> = list.split(' ').map(Principal::parse).collect();
        let people = Arc::new(people.with_context(|| format!("{scope} is damaged"))?);
        ensure!(!people.is_empty(), "{scope} is empty");
        let mut known = self.known.lock().unwrap();
        if known.len() >= MAX_KNOWN {
            known.clear();
        }
        known.insert(scope.into(), Arc::clone(&people));
        Ok(people)
    }

    /// Has the agents of others in a conversation answer this user.
    pub async fn let_answer(&self, scope: &str, user: &[u8; 32], now: i64) -> Result<()> {
        let key = format!("answers.{}.{}", id_of(scope), hex(user));
        let since = self.text(&key).await?.and_then(|it| it.parse().ok());
        if since.is_some_and(|it: i64| it + DAY_MS > now) {
            return Ok(());
        }
        self.store.set(&key, now.to_string().as_bytes()).await
    }

    pub async fn may_answer(&self, scope: &str, user: &[u8; 32], now: i64) -> Result<bool> {
        let key = format!("answers.{}.{}", id_of(scope), hex(user));
        let since = self.text(&key).await?.and_then(|it| it.parse().ok());
        Ok(since.is_some_and(|it: i64| it + ANSWER_MS > now))
    }

    /// Ends that for every conversation that both of these are in.
    pub async fn end_answers(&self, a: &[u8; 32], b: &[u8; 32]) -> Result<()> {
        for key in self.store.keys("answers").await? {
            let Some(id) = key.split('.').nth(1) else {
                continue;
            };
            let people = self.people(&format!("{DIRECT}{id}")).await?;
            if [a, b]
                .iter()
                .all(|user| people.iter().any(|it| it.user == **user))
            {
                self.delete(&key).await?;
            }
        }
        Ok(())
    }

    /// Whether others can find a user by name.
    pub async fn is_findable(&self, user: &[u8; 32]) -> Result<bool> {
        let key = format!("findable.{}", hex(user));
        Ok(self.store.get(&key).await?.is_some())
    }

    pub async fn set_findable(&self, user: &[u8; 32], on: bool) -> Result<()> {
        let key = format!("findable.{}", hex(user));
        match on {
            true => self.store.set(&key, b"").await,
            false => self.delete(&key).await,
        }
    }

    pub async fn findable(&self) -> Result<Vec<[u8; 32]>> {
        let keys = self.store.keys("findable").await?;
        let user = |key: &String| parse_user(key.strip_prefix("findable.")?);
        Ok(keys.iter().filter_map(user).collect())
    }

    /// The number of the latest message there that they have read.
    pub async fn read(&self, principal: &Principal, scope: &str) -> Result<u64> {
        let id = scope.strip_prefix(DIRECT).unwrap_or_default();
        let number = self.text(&format!("talk.{}.{id}", principal.key())).await?;
        Ok(number.and_then(|it| it.parse().ok()).unwrap_or(0))
    }

    /// Remembers that. They have to be in the conversation.
    pub async fn set_read(&self, principal: &Principal, scope: &str, number: u64) -> Result<()> {
        if self.read(principal, scope).await? >= number {
            return Ok(());
        }
        let id = scope.strip_prefix(DIRECT).unwrap_or_default();
        let key = format!("talk.{}.{id}", principal.key());
        self.store.set(&key, number.to_string().as_bytes()).await
    }

    /// The scopes of someone's conversations.
    pub async fn talks(&self, principal: &Principal) -> Result<Vec<String>> {
        let keys = self
            .store
            .keys(&format!("talk.{}", principal.key()))
            .await?;
        let id = |key: &String| Some(format!("{DIRECT}{}", key.rsplit('.').next()?));
        Ok(keys.iter().filter_map(id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn handles_follow_names() {
        let directory = Directory::new(Store::memory().unwrap());
        let (ann, bob) = (Principal::person([1; 32]), Principal::person([2; 32]));
        directory.meet(&ann.user, "Ann").await.unwrap();
        assert_eq!(directory.find("ANN").await.unwrap(), Some(ann.clone()));
        assert_eq!(directory.find("bob").await.unwrap(), None);
        assert_eq!(directory.find("ann/claude").await.unwrap(), None);
        assert_eq!(directory.find("a.b").await.unwrap(), None);
        directory.meet(&ann.user, "Anna").await.unwrap();
        assert_eq!(directory.find("ann").await.unwrap(), None);
        directory.meet(&bob.user, "ann").await.unwrap();
        assert_eq!(directory.find("Ann").await.unwrap(), Some(bob));
        assert_eq!(directory.handle(&ann).await.unwrap(), "Anna");
    }

    #[tokio::test]
    async fn blocked_and_forgotten_people() {
        let store = Store::memory().unwrap();
        let directory = Directory::new(store.clone());
        let (ann, bob) = (Principal::person([1; 32]), Principal::person([2; 32]));
        let agent = Principal {
            agent: Some("scout".into()),
            ..bob.clone()
        };
        directory.meet(&ann.user, "Ann").await.unwrap();
        directory.meet(&bob.user, "Bob").await.unwrap();
        directory.meet_agent(&agent).await.unwrap();
        for _ in 0..2 {
            directory.block(&ann.user, &bob.user, true).await.unwrap();
        }
        directory.block(&bob.user, &ann.user, true).await.unwrap();
        let blocked = directory.blocked(&ann.user).await.unwrap();
        assert_eq!(blocked, [bob.user].into());
        directory.block(&ann.user, &[3; 32], true).await.unwrap();
        directory.block(&ann.user, &[3; 32], false).await.unwrap();
        let pair = vec![ann.clone(), agent.clone()];
        let (scope, ..) = directory.open(pair).await.unwrap();
        for user in [&ann.user, &bob.user] {
            directory.let_answer(&scope, user, 5).await.unwrap();
            directory.set_findable(user, true).await.unwrap();
        }

        directory.forget(&bob.user).await.unwrap();
        assert_eq!(directory.find("bob").await.unwrap(), None);
        assert_eq!(directory.handle(&agent).await.unwrap(), NOBODY);
        assert!(directory.blocked(&ann.user).await.unwrap().is_empty());
        assert_eq!(directory.talks(&ann).await.unwrap(), [scope]);
        assert_eq!(directory.findable().await.unwrap(), [ann.user]);
        let id = hex(&bob.user);
        let keys = store.keys("").await.unwrap();
        assert!(!keys.iter().any(|it| it.contains(&id)), "{keys:?}");
    }

    #[tokio::test]
    async fn agents_of_others_answer_for_a_while() {
        let directory = Directory::new(Store::memory().unwrap());
        let (ann, bob) = ([1; 32], [2; 32]);
        let agent = Principal {
            user: bob,
            agent: Some("scout".into()),
        };
        let pair = vec![Principal::person(ann), agent];
        let (scope, ..) = directory.open(pair).await.unwrap();
        assert!(!directory.may_answer(&scope, &ann, 5).await.unwrap());
        directory.let_answer(&scope, &ann, 5).await.unwrap();
        assert!(directory.may_answer(&scope, &ann, 5).await.unwrap());
        assert!(!directory.may_answer(&scope, &bob, 5).await.unwrap());
        let late = 5 + ANSWER_MS;
        assert!(!directory.may_answer(&scope, &ann, late).await.unwrap());
        directory.end_answers(&bob, &[3; 32]).await.unwrap();
        assert!(directory.may_answer(&scope, &ann, 5).await.unwrap());
        directory.end_answers(&bob, &ann).await.unwrap();
        assert!(!directory.may_answer(&scope, &ann, 5).await.unwrap());
    }

    #[tokio::test]
    async fn the_same_people_have_one_conversation() {
        let store = Store::memory().unwrap();
        let directory = Directory::new(store.clone());
        let ann = Principal::person([1; 32]);
        let agent = Principal {
            agent: Some("claude-code".into()),
            ..ann.clone()
        };
        let pair = vec![ann.clone(), agent.clone()];
        let (scope, _, is_new) = directory.open(pair).await.unwrap();
        assert!(is_new && is_private(&scope));
        let again = vec![agent.clone(), ann.clone(), agent.clone()];
        let (same, _, is_new) = directory.open(again).await.unwrap();
        assert!(!is_new && same == scope);

        let later = Directory::new(store);
        assert_eq!(*later.people(&scope).await.unwrap(), [ann, agent.clone()]);
        assert_eq!(later.talks(&agent).await.unwrap(), [scope]);
        assert_eq!(*later.people(&agent.inbox()).await.unwrap(), [agent]);
        for nobody in ["direct/", "direct/x", "inbox/", "inbox/é"] {
            assert!(later.people(nobody).await.unwrap().is_empty());
        }
    }
}
