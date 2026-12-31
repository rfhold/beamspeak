//! Channels a person opened that the server does not otherwise list.

use std::collections::BTreeMap;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use beamspeak_protocol::{CHANNEL_CODE, INVITE_MARK};
use beamspeak_store::{ABSENT, ATTEMPTS, Store};

use crate::access::User;
use crate::people::{is_private, parse_user};
use crate::{Shared, hex};

const LIMIT: usize = 100;
const PREFIX: &str = "opened";

pub fn is_invite(name: &str) -> bool {
    let name = name.trim();
    let code = name.strip_prefix(CHANNEL_CODE).unwrap_or(name);
    name.contains(INVITE_MARK)
        || name.starts_with(INVITE_MARK.trim_start_matches('#'))
        || (code.len() == 32 && code.bytes().all(|it| it.is_ascii_hexdigit()))
}

pub fn ordinary(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !is_private(name) && name != beamspeak_tower::CHANNEL && !is_invite(name)
}

#[derive(Default)]
pub struct Recent {
    store: Option<Store>,
    names: Mutex<BTreeMap<User, Vec<String>>>,
    changing: tokio::sync::Mutex<()>,
}

impl Recent {
    pub async fn open(store: Option<&Store>) -> Result<Self> {
        let Some(store) = store else {
            return Ok(Self::default());
        };
        let mut names = BTreeMap::new();
        for key in store.keys(PREFIX).await? {
            let user = key
                .strip_prefix("opened.")
                .and_then(parse_user)
                .context("invalid opened key")?;
            if let Some(entry) = store.get(&key).await? {
                names.insert(user, serde_json::from_slice(&entry.value)?);
            }
        }
        Ok(Self {
            store: Some(store.clone()),
            names: Mutex::new(names),
            changing: Default::default(),
        })
    }

    pub fn list(&self, user: &User) -> Vec<String> {
        self.names
            .lock()
            .unwrap()
            .get(user)
            .cloned()
            .unwrap_or_default()
    }

    async fn record(&self, user: &User, name: &str) -> Result<Option<String>> {
        self.change(user, |names| {
            names.retain(|it| it != name);
            names.insert(0, name.to_owned());
            if names.len() > LIMIT {
                names.pop()
            } else {
                None
            }
        })
        .await
    }

    async fn change<T: Default>(
        &self,
        user: &User,
        edit: impl Fn(&mut Vec<String>) -> T,
    ) -> Result<T> {
        let Some(store) = &self.store else {
            return Ok(T::default());
        };
        let key = format!("{PREFIX}.{}", hex(user));
        for _ in 0..ATTEMPTS {
            let (mut names, revision) = match store.get(&key).await? {
                Some(entry) => (serde_json::from_slice(&entry.value)?, entry.revision),
                None => (Vec::new(), ABSENT),
            };
            let result = edit(&mut names);
            if names.is_empty() {
                if revision == ABSENT || store.delete(&key, revision).await? {
                    self.names.lock().unwrap().remove(user);
                    return Ok(result);
                }
            } else {
                let value = serde_json::to_vec(&names)?;
                if store.put(&key, &value, revision, None).await?.is_some() {
                    self.names.lock().unwrap().insert(*user, names);
                    return Ok(result);
                }
            }
        }
        bail!("opened channels keep changing")
    }

    /// Prevents new writes until the caller has marked a deleted account.
    pub async fn forget(&self, user: &User) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.changing.lock().await;
        self.change(user, Vec::clear).await?;
        Ok(guard)
    }

    pub async fn remove(&self, name: &str, user: &User) -> Result<()> {
        let _guard = self.changing.lock().await;
        self.change(user, |names| names.retain(|it| it != name))
            .await
    }

    pub async fn remove_channel(&self, name: &str) -> Result<()> {
        let _guard = self.changing.lock().await;
        let users: Vec<_> = self
            .names
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, names)| names.iter().any(|it| it == name))
            .map(|(user, _)| *user)
            .collect();
        for user in users {
            self.change(&user, |names| names.retain(|it| it != name))
                .await?;
        }
        Ok(())
    }
}

impl Shared {
    pub async fn remember(&self, user: &User, name: &str) -> Result<()> {
        let Some(store) = &self.config.store else {
            return Ok(());
        };
        if !ordinary(name)
            || self
                .rooms(&self.hub.lock().unwrap())
                .iter()
                .any(|it| it == name)
        {
            return Ok(());
        }
        let _guard = self.recent.changing.lock().await;
        if self.access.has_channel(name)
            || self.since(user, name).is_none()
            || self
                .recent
                .names
                .lock()
                .unwrap()
                .get(user)
                .and_then(|it| it.first())
                .is_some_and(|it| it == name)
        {
            return Ok(());
        }
        // A pass issued before account deletion may not have expired yet.
        if !self.config.accounts.is_empty()
            && store.get(&crate::forget::mark(user)).await?.is_some()
        {
            return Ok(());
        }
        let evicted = self.recent.record(user, name).await?;
        let hub = self.hub.lock().unwrap();
        let mut list = self.channel_list(&hub, user);
        if let Some(name) = evicted
            && self.since(user, &name).is_some()
            && !list.channels.iter().any(|it| it.name == name)
        {
            list.evicted_shortcut = name;
        }
        hub.tell_user(user, beamspeak_protocol::Body::ChannelList(list));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keeps_only_the_last_hundred_distinct_names_per_person() {
        let store = Store::memory().unwrap();
        let recent = Recent::open(Some(&store)).await.unwrap();
        let (ann, bob) = ([1; 32], [2; 32]);
        recent.record(&bob, "0").await.unwrap();
        for i in 0..LIMIT {
            recent.record(&ann, &i.to_string()).await.unwrap();
        }
        assert_eq!(recent.record(&ann, "0").await.unwrap(), None);
        assert_eq!(
            recent.record(&ann, "more").await.unwrap().as_deref(),
            Some("1")
        );
        let recent = Recent::open(Some(&store)).await.unwrap();
        let list = recent.list(&ann);
        assert_eq!(list.len(), LIMIT);
        assert_eq!(list[..2], ["more", "0"]);
        assert!(!list.iter().any(|it| it == "1"));
        assert_eq!(recent.list(&bob), ["0"]);
        recent.remove_channel("0").await.unwrap();
        recent.remove("more", &ann).await.unwrap();
        let recent = Recent::open(Some(&store)).await.unwrap();
        assert_eq!(recent.list(&ann).len(), LIMIT - 2);
        assert!(recent.list(&bob).is_empty());
        drop(recent.forget(&ann).await.unwrap());
        assert!(store.keys(PREFIX).await.unwrap().is_empty());
    }
}
