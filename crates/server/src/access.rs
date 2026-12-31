//! Who may enter which channel, and who may let others in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use beamspeak_protocol::{self as pb, CHANNEL_CODE, MAX_INVITED};
use beamspeak_store::{ABSENT, ATTEMPTS, Store};
use serde::{Deserialize, Serialize};

use crate::hex;
use crate::members::{LIFETIME, seconds};

const KEY: &str = "access";
const MAX_CHANNELS: usize = 500;
/// Open ones at the same time, for one channel.
const MAX_INVITES: usize = 100;
/// The same for each person who is no owner.
pub const MAX_OWN_INVITES: usize = 10;
const MAX_SELECTED: usize = 500;

pub type User = [u8; 32];

/// What someone is to the server as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Owner,
    Member,
    /// At most a guest in some channels.
    Outsider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum Who {
    #[default]
    Owners,
    Selected,
    Anyone,
}

/// Who can let others in, apart from the owners.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Policy {
    who: Who,
    selected: BTreeSet<User>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Rules {
    /// For the whole server.
    inviting: Policy,
    channels: BTreeMap<String, Channel>,
    /// Invites to the whole server that no owner made. The others are only in
    /// the list of members.
    makers: BTreeMap<String, Maker>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Maker {
    by: User,
    expires: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub private: bool,
    pub inviting: Policy,
    /// Whoever accepted an invite, with the number of the first message that
    /// they may read.
    #[serde(with = "pairs")]
    pub grants: BTreeMap<User, u64>,
    pub invites: BTreeMap<String, Invite>,
}

/// To one channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invite {
    /// In seconds of Unix time.
    pub expires: u64,
    pub people: u32,
    pub by: User,
    /// Whether it shows what was said before.
    pub history: bool,
    /// Who was removed since it was made, and cannot come back with it.
    barred: BTreeSet<User>,
}

/// JSON has no maps with such keys.
mod pairs {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(map: &BTreeMap<User, u64>, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(map)
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<BTreeMap<User, u64>, D::Error> {
        let pairs = Vec::<(User, u64)>::deserialize(from)?;
        Ok(pairs.into_iter().collect())
    }
}

impl Policy {
    pub fn parse(policy: Option<pb::InvitePolicy>) -> Result<Self> {
        let policy = policy.unwrap_or_default();
        let who = match policy.who() {
            pb::Inviting::Unspecified => Who::Owners,
            pb::Inviting::Selected => Who::Selected,
            pb::Inviting::Anyone => Who::Anyone,
        };
        let selected = policy.selected.iter().filter(|_| who == Who::Selected);
        let selected = selected.map(|it| User::try_from(it.as_ref()));
        let selected: BTreeSet<_> = selected
            .collect::<Result<_, _>>()
            .context("that is not a user")?;
        ensure!(selected.len() <= MAX_SELECTED, "that is too many people");
        Ok(Self { who, selected })
    }

    pub fn describe(&self) -> pb::InvitePolicy {
        let who = match self.who {
            Who::Owners => pb::Inviting::Unspecified,
            Who::Selected => pb::Inviting::Selected,
            Who::Anyone => pb::Inviting::Anyone,
        };
        pb::InvitePolicy {
            who: who.into(),
            selected: self.selected.iter().map(|it| it.to_vec().into()).collect(),
        }
    }

    fn covers(&self, user: &User) -> bool {
        match self.who {
            Who::Owners => false,
            Who::Selected => self.selected.contains(user),
            Who::Anyone => true,
        }
    }
}

impl Rules {
    fn since(&self, user: &User, standing: Standing, channel: &str) -> Option<u64> {
        let rules = self.channels.get(channel);
        let is_open = !rules.is_some_and(|it| it.private);
        match standing {
            Standing::Owner => Some(0),
            Standing::Member if is_open => Some(0),
            _ => rules?.grants.get(user).copied(),
        }
    }

    fn may_invite_to(&self, user: &User, standing: Standing, channel: &str) -> bool {
        // Guests can only if they are selected.
        let is_guest = standing == Standing::Outsider;
        let covered = |it: &Channel| {
            it.inviting.covers(user) && !(is_guest && it.inviting.who == Who::Anyone)
        };
        standing == Standing::Owner
            || self.since(user, standing, channel).is_some()
                && self.channels.get(channel).is_some_and(covered)
    }
}

/// Kept in the store. Without one, every channel is open to everyone who may use
/// the server.
pub struct Access {
    store: Option<Store>,
    /// As in the store.
    rules: Mutex<Rules>,
    changing: tokio::sync::Mutex<()>,
}

impl Access {
    pub async fn open(store: Option<Store>) -> Result<Self> {
        let rules = match &store {
            Some(store) => load(store).await?.0,
            None => Rules::default(),
        };
        Ok(Self {
            store,
            rules: Mutex::new(rules),
            changing: Default::default(),
        })
    }

    /// The first message that they may read there. `None` if they may not enter.
    pub fn since(&self, user: &User, standing: Standing, channel: &str) -> Option<u64> {
        self.rules.lock().unwrap().since(user, standing, channel)
    }

    pub fn may_invite_to(&self, user: &User, standing: Standing, channel: &str) -> bool {
        let rules = self.rules.lock().unwrap();
        rules.may_invite_to(user, standing, channel)
    }

    /// Into the whole server.
    pub fn may_invite(&self, user: &User, standing: Standing) -> bool {
        match standing {
            Standing::Owner => true,
            Standing::Member => self.rules.lock().unwrap().inviting.covers(user),
            Standing::Outsider => false,
        }
    }

    /// Remembers who makes an invite to the whole server, before it works. Those
    /// in `open` are not used up yet.
    pub async fn note_maker(
        &self,
        code: &str,
        by: &User,
        standing: Standing,
        open: &BTreeSet<String>,
        now: SystemTime,
    ) -> Result<()> {
        self.change(|rules| {
            let covered = standing == Standing::Member && rules.inviting.covers(by);
            ensure!(covered, "you cannot invite others here");
            rules.makers.retain(|_, it| it.expires > seconds(now));
            let makers = rules.makers.iter();
            let own = makers.filter(|(code, it)| it.by == *by && open.contains(*code));
            let own = own.count();
            ensure!(own < MAX_OWN_INVITES, "too many open invites");
            let maker = Maker {
                by: *by,
                // It must not be forgotten before the invite ends.
                expires: seconds(now + 2 * LIFETIME),
            };
            rules.makers.insert(code.into(), maker);
            Ok(())
        })
        .await
    }

    /// `None` if that was an owner.
    pub fn maker(&self, code: &str) -> Option<User> {
        let rules = self.rules.lock().unwrap();
        rules.makers.get(code).map(|it| it.by)
    }

    /// The invites to the whole server that someone made.
    pub fn made(&self, by: &User) -> Vec<String> {
        let rules = self.rules.lock().unwrap();
        let made = rules.makers.iter().filter(|(_, it)| it.by == *by);
        made.map(|(code, _)| code.clone()).collect()
    }

    /// The open invites to channels that someone made.
    pub fn invites_by(&self, by: &User, now: SystemTime) -> Vec<pb::Invite> {
        let rules = self.rules.lock().unwrap();
        let channels = rules.channels.iter();
        let invites = channels.flat_map(|(name, it)| it.invites.iter().map(move |it| (name, it)));
        let own = invites.filter(|(_, (_, it))| it.by == *by && it.expires > seconds(now));
        own.map(|(name, (code, it))| describe_invite(name, code.clone(), it))
            .collect()
    }

    pub async fn forget_maker(&self, code: &str) -> Result<()> {
        if self.maker(code).is_none() {
            return Ok(());
        }
        self.change(|rules| {
            rules.makers.remove(code);
            Ok(())
        })
        .await
    }

    pub fn inviting(&self) -> Policy {
        self.rules.lock().unwrap().inviting.clone()
    }

    pub fn is_private(&self, channel: &str) -> bool {
        let rules = self.rules.lock().unwrap();
        rules.channels.get(channel).is_some_and(|it| it.private)
    }

    /// Those with rules of their own.
    pub fn channels(&self) -> Vec<String> {
        self.rules
            .lock()
            .unwrap()
            .channels
            .keys()
            .cloned()
            .collect()
    }

    pub fn channel(&self, name: &str) -> Option<Channel> {
        self.rules.lock().unwrap().channels.get(name).cloned()
    }

    pub fn has_channel(&self, name: &str) -> bool {
        self.rules.lock().unwrap().channels.contains_key(name)
    }

    /// Where someone was let in.
    pub fn grants(&self, user: &User) -> Vec<String> {
        let rules = self.rules.lock().unwrap();
        let granted = rules.channels.iter();
        let granted = granted.filter(|(_, it)| it.grants.contains_key(user));
        granted.map(|(name, _)| name.clone()).collect()
    }

    /// Everyone who was let into some channel.
    pub fn granted(&self) -> BTreeSet<User> {
        let rules = self.rules.lock().unwrap();
        let grants = rules.channels.values().flat_map(|it| it.grants.keys());
        grants.copied().collect()
    }

    pub async fn set_inviting(&self, policy: Policy) -> Result<()> {
        self.change(|rules| {
            rules.inviting = policy.clone();
            Ok(())
        })
        .await
    }

    pub async fn set_channel(
        &self,
        name: &str,
        private: bool,
        inviting: Policy,
        create_only: bool,
    ) -> Result<()> {
        self.change(|rules| {
            let is_known = rules.channels.contains_key(name);
            ensure!(!create_only || !is_known, "that channel already exists");
            ensure!(
                is_known || rules.channels.len() < MAX_CHANNELS,
                "there are too many channels"
            );
            let channel = rules.channels.entry(name.into()).or_default();
            channel.private = private;
            channel.inviting = inviting.clone();
            Ok(())
        })
        .await
    }

    pub async fn remove_channel(&self, name: &str) -> Result<()> {
        self.change(|rules| {
            rules.channels.remove(name);
            Ok(())
        })
        .await
    }

    pub async fn invite(
        &self,
        channel: &str,
        by: &User,
        standing: Standing,
        (people, history): (u32, bool),
        now: SystemTime,
    ) -> Result<(String, Invite)> {
        ensure!(
            (1..=MAX_INVITED).contains(&people),
            "an invite is for 1 to {MAX_INVITED} people"
        );
        ensure!(
            !history || standing == Standing::Owner,
            "only owners can share what was said before"
        );
        let mut code = [0; 16];
        getrandom::fill(&mut code)?;
        let code = format!("{CHANNEL_CODE}{}", hex(&code));
        let invite = Invite {
            expires: seconds(now + LIFETIME),
            people,
            by: *by,
            history,
            barred: BTreeSet::new(),
        };
        self.change(|rules| {
            ensure!(
                rules.may_invite_to(by, standing, channel),
                "you cannot invite others there"
            );
            let is_known = rules.channels.contains_key(channel);
            ensure!(
                is_known || rules.channels.len() < MAX_CHANNELS,
                "there are too many channels"
            );
            let channel = rules.channels.entry(channel.into()).or_default();
            channel.tidy(now);
            let own = channel.invites.values().filter(|it| it.by == *by).count();
            let is_full = channel.invites.len() >= MAX_INVITES
                || standing != Standing::Owner && own >= MAX_OWN_INVITES;
            ensure!(!is_full, "too many open invites");
            channel.invites.insert(code.clone(), invite.clone());
            Ok(())
        })
        .await?;
        Ok((code, invite))
    }

    /// The channel that an invite is for, if it still works for this user.
    pub fn look(
        &self,
        code: &str,
        user: &User,
        standing_of: impl Fn(&User) -> Standing,
        now: SystemTime,
    ) -> Result<(String, Invite)> {
        let rules = self.rules.lock().unwrap();
        rules.usable(code, user, standing_of, now)
    }

    /// Lets the user into the channel. `next` is the number that its next message
    /// gets.
    pub async fn redeem(
        &self,
        code: &str,
        user: &User,
        standing_of: impl Fn(&User) -> Standing,
        next: u64,
        now: SystemTime,
    ) -> Result<String> {
        let name = Mutex::new(String::new());
        self.change(|rules| {
            let (channel, invite) = rules.usable(code, user, &standing_of, now)?;
            let since = if invite.history { 0 } else { next };
            let place = rules.channels.get_mut(&channel);
            *name.lock().unwrap() = channel;
            let place = place.context("that channel is gone")?;
            // It never takes away what they could read already.
            let known = place.grants.get(user).copied();
            if known.is_some_and(|it| it <= since) {
                return Ok(());
            }
            place.grants.insert(*user, since);
            if known.is_none()
                && let Some(invite) = place.invites.get_mut(code)
            {
                invite.people -= 1;
                if invite.people == 0 {
                    place.invites.remove(code);
                }
            }
            Ok(())
        })
        .await?;
        Ok(name.into_inner().unwrap())
    }

    /// Whoever leaves by themselves can come back with the same invite.
    pub async fn revoke(&self, channel: &str, user: &User, bar: bool) -> Result<()> {
        self.change(|rules| {
            let channel = rules.channels.get_mut(channel);
            let Some(channel) = channel.filter(|it| it.grants.contains_key(user)) else {
                bail!("they were not let in there");
            };
            channel.revoke(user, bar);
            Ok(())
        })
        .await
    }

    /// Takes back access to every channel.
    pub async fn revoke_all(&self, user: &User) -> Result<()> {
        if self.store.is_none() {
            return Ok(());
        }
        self.change(|rules| {
            rules.inviting.selected.remove(user);
            for channel in rules.channels.values_mut() {
                channel.inviting.selected.remove(user);
                channel.revoke(user, true);
            }
            Ok(())
        })
        .await
    }

    /// Whether anything here names them.
    pub fn knows(&self, user: &User) -> bool {
        let rules = self.rules.lock().unwrap();
        let mut channels = rules.channels.values();
        rules.inviting.selected.contains(user)
            || rules.makers.values().any(|it| it.by == *user)
            || channels.any(|it| {
                let mut invites = it.invites.values();
                it.grants.contains_key(user)
                    || it.inviting.selected.contains(user)
                    || invites.any(|it| it.by == *user || it.barred.contains(user))
            })
    }

    /// Forgets someone whose account is gone, with the invites they made.
    pub async fn forget(&self, user: &User) -> Result<()> {
        self.change(|rules| {
            rules.inviting.selected.remove(user);
            rules.makers.retain(|_, it| it.by != *user);
            for channel in rules.channels.values_mut() {
                channel.inviting.selected.remove(user);
                channel.grants.remove(user);
                channel.invites.retain(|_, it| it.by != *user);
                for invite in channel.invites.values_mut() {
                    invite.barred.remove(user);
                }
            }
            Ok(())
        })
        .await
    }

    /// Makes an invite worthless, for owners and whoever made it.
    pub async fn cancel(&self, code: &str, by: &User, standing: Standing) -> Result<()> {
        self.change(|rules| {
            for channel in rules.channels.values_mut() {
                if let Some(invite) = channel.invites.get(code)
                    && (invite.by == *by || standing == Standing::Owner)
                {
                    channel.invites.remove(code);
                    return Ok(());
                }
            }
            bail!("that invite was already used or has expired")
        })
        .await
    }

    /// Changes the rules only if they can also be saved.
    async fn change(&self, change: impl Fn(&mut Rules) -> Result<()>) -> Result<()> {
        let Some(store) = &self.store else {
            bail!("this server has nowhere to keep who may enter a channel");
        };
        let broken = |err: anyhow::Error| {
            eprintln!("cannot save who may enter which channel: {err:#}");
            anyhow::anyhow!("the server cannot save who may enter")
        };
        let _one_by_one = self.changing.lock().await;
        for _ in 0..ATTEMPTS {
            let (mut rules, revision) = load(store).await.map_err(broken)?;
            change(&mut rules)?;
            let value = serde_json::to_vec(&rules)?;
            let saved = store.put(KEY, &value, revision, None).await;
            if saved.map_err(broken)?.is_some() {
                *self.rules.lock().unwrap() = rules;
                return Ok(());
            }
        }
        Err(broken(anyhow::anyhow!("they keep changing")))
    }
}

impl Rules {
    fn usable(
        &self,
        code: &str,
        user: &User,
        standing_of: impl Fn(&User) -> Standing,
        now: SystemTime,
    ) -> Result<(String, Invite)> {
        let mut channels = self.channels.iter();
        let found = channels.find_map(|(name, it)| Some((name, it.invites.get(code)?)));
        let found = found.filter(|(_, it)| it.expires > seconds(now));
        let (name, invite) = found.context("this invite has expired or was already used")?;
        ensure!(
            !invite.barred.contains(user),
            "you were removed, so you need a new invite"
        );
        // They may have lost that right since.
        ensure!(
            self.may_invite_to(&invite.by, standing_of(&invite.by), name),
            "whoever made this invite can no longer invite others"
        );
        Ok((name.clone(), invite.clone()))
    }
}

impl Channel {
    pub fn tidy(&mut self, now: SystemTime) {
        self.invites.retain(|_, it| it.expires > seconds(now));
    }

    fn revoke(&mut self, user: &User, bar: bool) {
        self.grants.remove(user);
        if bar {
            for invite in self.invites.values_mut() {
                invite.barred.insert(*user);
            }
        }
    }
}

/// With the revision.
async fn load(store: &Store) -> Result<(Rules, u64)> {
    let Some(entry) = store.get(KEY).await? else {
        return Ok((Rules::default(), ABSENT));
    };
    let rules = serde_json::from_slice(&entry.value).context("who may enter is damaged")?;
    Ok((rules, entry.revision))
}

pub fn describe_invite(channel: &str, code: String, invite: &Invite) -> pb::Invite {
    pb::Invite {
        code,
        expires_ms: Duration::from_secs(invite.expires).as_millis() as u64,
        people: invite.people,
        channel: channel.into(),
        history: invite.history,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: User = [1; 32];
    const ANN: User = [2; 32];
    const EVE: User = [3; 32];

    fn standing(user: &User) -> Standing {
        match *user {
            OWNER => Standing::Owner,
            ANN => Standing::Member,
            _ => Standing::Outsider,
        }
    }

    fn may_enter(access: &Access, user: &User, channel: &str) -> Option<u64> {
        access.since(user, standing(user), channel)
    }

    fn selected(user: User) -> Policy {
        Policy {
            who: Who::Selected,
            selected: [user].into(),
        }
    }

    async fn invite(access: &Access, by: &User, history: bool) -> Result<String> {
        let now = SystemTime::now();
        let made = access.invite("den", by, standing(by), (1, history), now);
        Ok(made.await?.0)
    }

    #[tokio::test]
    async fn create_only_checks_the_stored_rules_even_with_a_stale_cache() {
        let store = Store::memory().unwrap();
        let first = Access::open(Some(store.clone())).await.unwrap();
        let second = Access::open(Some(store.clone())).await.unwrap();
        first
            .set_channel("den", true, selected(ANN), true)
            .await
            .unwrap();
        let duplicate = second.set_channel("den", false, Policy::default(), true);
        assert!(duplicate.await.is_err());
        let saved = Access::open(Some(store)).await.unwrap();
        let den = saved.channel("den").unwrap();
        assert!(den.private);
        assert_eq!(den.inviting, selected(ANN));
    }

    #[tokio::test]
    async fn private_channels_need_a_grant_and_guests_get_nothing_else() {
        let store = Store::memory().unwrap();
        let access = Access::open(Some(store.clone())).await.unwrap();
        let now = SystemTime::now();
        assert_eq!(may_enter(&access, &ANN, "den"), Some(0), "as before");
        assert_eq!(may_enter(&access, &EVE, "den"), None);
        let private = access.set_channel("den", true, Policy::default(), false);
        private.await.unwrap();
        assert_eq!(may_enter(&access, &ANN, "den"), None);
        assert_eq!(may_enter(&access, &OWNER, "den"), Some(0));

        let code = invite(&access, &OWNER, false).await.unwrap();
        assert!(code.starts_with(CHANNEL_CODE));
        assert!(!access.look(&code, &EVE, standing, now).unwrap().1.history);
        let name = access.redeem(&code, &EVE, standing, 7, now).await.unwrap();
        assert_eq!(name, "den");
        assert!(access.redeem(&code, &ANN, standing, 7, now).await.is_err());
        let access = Access::open(Some(store)).await.unwrap();
        assert_eq!(may_enter(&access, &EVE, "den"), Some(7));
        assert_eq!(may_enter(&access, &EVE, "lobby"), None);
        assert_eq!(access.grants(&EVE), ["den"]);

        // More history is added, and never taken away.
        let all = invite(&access, &OWNER, true).await.unwrap();
        access.redeem(&all, &EVE, standing, 9, now).await.unwrap();
        assert_eq!(may_enter(&access, &EVE, "den"), Some(0));
        let less = invite(&access, &OWNER, false).await.unwrap();
        access.redeem(&less, &EVE, standing, 9, now).await.unwrap();
        assert_eq!(may_enter(&access, &EVE, "den"), Some(0));

        // Whoever is removed needs a new invite, which counts from then on.
        access.revoke("den", &EVE, true).await.unwrap();
        assert_eq!(may_enter(&access, &EVE, "den"), None);
        assert!(access.redeem(&less, &EVE, standing, 9, now).await.is_err());
        let new = invite(&access, &OWNER, false).await.unwrap();
        access.redeem(&new, &EVE, standing, 12, now).await.unwrap();
        assert_eq!(may_enter(&access, &EVE, "den"), Some(12));
        access.revoke("den", &EVE, false).await.unwrap();
        access
            .redeem(&less, &EVE, standing, 14, now)
            .await
            .unwrap_err();
        let late = now + LIFETIME;
        let new = invite(&access, &OWNER, false).await.unwrap();
        assert!(access.redeem(&new, &ANN, standing, 1, late).await.is_err());
    }

    #[tokio::test]
    async fn only_those_whom_the_owner_lets_can_invite() {
        let access = Access::open(Some(Store::memory().unwrap())).await.unwrap();
        let now = SystemTime::now();
        assert!(invite(&access, &ANN, false).await.is_err());
        access
            .set_channel("den", false, selected(ANN), false)
            .await
            .unwrap();
        assert!(invite(&access, &ANN, true).await.is_err(), "no history");
        let code = invite(&access, &ANN, false).await.unwrap();
        assert!(invite(&access, &EVE, false).await.is_err());
        // The right has to last until someone uses the invite.
        let none = access.set_channel("den", false, Policy::default(), false);
        none.await.unwrap();
        assert!(access.redeem(&code, &EVE, standing, 1, now).await.is_err());
        access
            .set_channel("den", true, selected(ANN), false)
            .await
            .unwrap();
        assert!(access.redeem(&code, &EVE, standing, 1, now).await.is_err());
        let anyone = Policy {
            who: Who::Anyone,
            ..Default::default()
        };
        access
            .set_channel("den", false, anyone, false)
            .await
            .unwrap();
        access.redeem(&code, &EVE, standing, 1, now).await.unwrap();
        assert!(invite(&access, &EVE, false).await.is_err(), "only a guest");
        let chosen = access.set_channel("den", false, selected(EVE), false);
        chosen.await.unwrap();
        assert!(invite(&access, &EVE, false).await.is_ok());
        assert!(!access.may_invite(&EVE, Standing::Outsider));

        access.set_inviting(selected(ANN)).await.unwrap();
        assert!(access.may_invite(&ANN, Standing::Member));
        access.revoke_all(&ANN).await.unwrap();
        assert!(!access.may_invite(&ANN, Standing::Member));
        let chosen = access.set_channel("den", false, selected(ANN), false);
        chosen.await.unwrap();
        for _ in 0..MAX_OWN_INVITES {
            invite(&access, &ANN, false).await.unwrap();
        }
        let last = invite(&access, &ANN, false).await;
        assert!(last.is_err(), "one member cannot use up all of them");
        access.forget(&ANN).await.unwrap();
        let chosen = access.set_channel("den", false, selected(ANN), false);
        chosen.await.unwrap();
        invite(&access, &ANN, false).await.unwrap();
    }

    #[tokio::test]
    async fn invites_can_be_cancelled_and_nothing_changes_without_a_store() {
        let access = Access::open(Some(Store::memory().unwrap())).await.unwrap();
        let now = SystemTime::now();
        let code = invite(&access, &OWNER, false).await.unwrap();
        assert!(access.cancel(&code, &ANN, Standing::Member).await.is_err());
        access.cancel(&code, &OWNER, Standing::Owner).await.unwrap();
        assert!(access.look(&code, &EVE, standing, now).is_err());

        let access = Access::open(None).await.unwrap();
        assert!(invite(&access, &OWNER, false).await.is_err());
        let set = access.set_channel("den", true, Policy::default(), false);
        assert!(set.await.is_err());
        assert_eq!(may_enter(&access, &ANN, "den"), Some(0));
    }
}
