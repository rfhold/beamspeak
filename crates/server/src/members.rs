//! Who was let in with an invite.

use std::collections::{BTreeSet, HashMap};
use std::fmt::{self, Display, Formatter};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Error, Result, anyhow, ensure};
use beamspeak_protocol::{MAX_INVITED, clean_alias};
use beamspeak_store::{ABSENT, ATTEMPTS, Store};

use crate::hex;
use crate::trust::parse_key;

const KEY: &str = "members";
pub(crate) const LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Open ones at the same time.
const MAX_INVITES: usize = 200;

/// The members of a server, and invites for more.
pub struct Members {
    store: Store,
    /// As in the store.
    list: Mutex<List>,
    changing: tokio::sync::Mutex<()>,
}

/// With the alias each used last. Empty if there was none.
pub(crate) type Users = HashMap<[u8; 32], String>;

#[derive(Debug, Clone, Default, PartialEq)]
struct List {
    members: Users,
    owners: Users,
    invites: HashMap<String, Invite>,
}

#[derive(Debug, Clone, PartialEq)]
struct Invite {
    /// In seconds of Unix time.
    expires: u64,
    /// Whether it makes someone an owner.
    owner: bool,
    /// How many people it still lets in.
    people: u32,
    /// Who was removed since it was made, and cannot come back with it.
    barred: BTreeSet<[u8; 32]>,
}

/// An invite that others can still use.
pub(crate) struct Open {
    pub(crate) code: String,
    pub(crate) expires: SystemTime,
    pub(crate) people: u32,
}

impl Members {
    /// Begins with those in `text` if the store has none: a line for each, with
    /// `member` or `owner`, their key or account id, and `#` with their name.
    pub async fn open(store: Store, text: &str) -> Result<Self> {
        let first = List::parse(text)?.to_string();
        // Better to fail now than at the first invite.
        store.put(KEY, first.as_bytes(), ABSENT, None).await?;
        let (list, _) = load(&store).await?;
        Ok(Self {
            store,
            list: Mutex::new(list),
            changing: Default::default(),
        })
    }

    pub(crate) fn contains(&self, user: &[u8; 32]) -> bool {
        let list = self.list.lock().unwrap();
        list.members.contains_key(user) || list.owners.contains_key(user)
    }

    pub(crate) fn is_owner(&self, user: &[u8; 32]) -> bool {
        self.list.lock().unwrap().owners.contains_key(user)
    }

    /// The members and the owners.
    pub(crate) fn users(&self) -> (Users, Users) {
        let list = self.list.lock().unwrap();
        (list.members.clone(), list.owners.clone())
    }

    /// Leaves out those that make owners.
    pub(crate) fn invites(&self, now: SystemTime) -> Vec<Open> {
        let list = self.list.lock().unwrap();
        let usable = |invite: &Invite| !invite.owner && invite.expires > seconds(now);
        let invites = list.invites.iter().filter(|(_, invite)| usable(invite));
        invites
            .map(|(code, invite)| Open {
                code: code.clone(),
                expires: UNIX_EPOCH + Duration::from_secs(invite.expires),
                people: invite.people,
            })
            .collect()
    }

    /// Remembers what a member is called, for when they are not there.
    pub(crate) async fn set_alias(
        &self,
        user: &[u8; 32],
        alias: &str,
        now: SystemTime,
    ) -> Result<()> {
        let known = |list: &List| {
            let users = [&list.members, &list.owners];
            users.iter().find_map(|users| users.get(user).cloned())
        };
        let old = known(&self.list.lock().unwrap());
        if alias.is_empty() || old.is_none_or(|old| old == alias) {
            return Ok(());
        }
        self.change(now, |list| {
            for users in [&mut list.members, &mut list.owners] {
                if let Some(old) = users.get_mut(user) {
                    *old = alias.into();
                }
            }
            Ok(())
        })
        .await
    }

    /// A code that makes someone the first owner, if there is none yet. Any
    /// earlier one stops working.
    pub async fn invite_owner(&self) -> Result<Option<String>> {
        if !self.list.lock().unwrap().owners.is_empty() {
            return Ok(None);
        }
        let now = SystemTime::now();
        self.change(now, |list| {
            list.invites.retain(|_, invite| !invite.owner);
            Ok(())
        })
        .await?;
        Ok(Some(self.add_invite(new_code()?, true, 1, now).await?.code))
    }

    /// Makes an invite for so many people, with a [`new_code`].
    pub(crate) async fn invite(&self, code: String, people: u32, now: SystemTime) -> Result<Open> {
        ensure!(
            (1..=MAX_INVITED).contains(&people),
            "an invite is for 1 to {MAX_INVITED} people"
        );
        self.add_invite(code, false, people, now).await
    }

    async fn add_invite(
        &self,
        code: String,
        owner: bool,
        people: u32,
        now: SystemTime,
    ) -> Result<Open> {
        let expires = now + LIFETIME;
        self.change(now, |list| {
            ensure!(list.invites.len() < MAX_INVITES, "too many open invites");
            let invite = Invite {
                expires: seconds(expires),
                owner,
                people,
                barred: BTreeSet::new(),
            };
            list.invites.insert(code.clone(), invite);
            Ok(())
        })
        .await?;
        Ok(Open {
            code,
            expires,
            people,
        })
    }

    /// Also keeps out someone who is no member, but holds an earlier invite.
    pub(crate) async fn remove(&self, user: &[u8; 32], now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            list.members.remove(user);
            for invite in list.invites.values_mut().filter(|it| !it.owner) {
                invite.barred.insert(*user);
            }
            Ok(())
        })
        .await
    }

    /// Forgets someone whose account is gone, even an owner.
    pub(crate) async fn forget(&self, user: &[u8; 32], now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            list.members.remove(user);
            list.owners.remove(user);
            for invite in list.invites.values_mut() {
                invite.barred.remove(user);
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn cancel(&self, code: &str, now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            let invite = list.invites.remove(code);
            let is_open = invite.is_some_and(|invite| !invite.owner);
            ensure!(is_open, "that invite was already used or has expired");
            Ok(())
        })
        .await
    }

    /// As [`Self::cancel`], if it is still there.
    pub(crate) async fn withdraw(&self, code: &str, now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            list.invites.remove(code);
            Ok(())
        })
        .await
    }

    /// Lets the user in if the code is good, which then lets in one less.
    pub(crate) async fn redeem(&self, code: &str, user: &[u8; 32], now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            let invite = list.invites.get_mut(code);
            let invite = invite.context("this invite has expired or was already used")?;
            ensure!(
                !invite.barred.contains(user),
                "you were removed, so you need a new invite"
            );
            let users = if invite.owner {
                &mut list.owners
            } else {
                &mut list.members
            };
            // They may come twice at the same time.
            if users.contains_key(user) {
                return Ok(());
            }
            users.insert(*user, String::new());
            invite.people -= 1;
            if invite.people == 0 {
                list.invites.remove(code);
            }
            Ok(())
        })
        .await
    }

    /// Changes the list only if that can also be saved.
    async fn change(
        &self,
        now: SystemTime,
        change: impl Fn(&mut List) -> Result<()>,
    ) -> Result<()> {
        let _one_by_one = self.changing.lock().await;
        for _ in 0..ATTEMPTS {
            let (mut list, revision) = load(&self.store).await.map_err(broken)?;
            list.invites
                .retain(|_, invite| invite.expires > seconds(now));
            change(&mut list)?;
            let text = list.to_string();
            let saved = self.store.put(KEY, text.as_bytes(), revision, None);
            if saved.await.map_err(broken)?.is_some() {
                *self.list.lock().unwrap() = list;
                return Ok(());
            }
        }
        Err(broken(anyhow!("it keeps changing")))
    }
}

pub(crate) fn new_code() -> Result<String> {
    let mut code = [0; 16];
    getrandom::fill(&mut code)?;
    Ok(hex(&code))
}

/// With the revision.
async fn load(store: &Store) -> Result<(List, u64)> {
    let Some(entry) = store.get(KEY).await? else {
        return Ok((List::default(), ABSENT));
    };
    let list = List::parse(std::str::from_utf8(&entry.value)?)?;
    Ok((list, entry.revision))
}

/// What users see instead.
fn broken(err: Error) -> Error {
    eprintln!("cannot save the list of members: {err:#}");
    anyhow!("the server cannot save its list of members")
}

impl List {
    fn parse(text: &str) -> Result<Self> {
        let mut list = Self::default();
        for (index, line) in text.lines().enumerate() {
            let (line, comment) = line.split_once('#').unwrap_or((line, ""));
            let alias = clean_alias(comment);
            let words: Vec<&str> = line.split_whitespace().collect();
            let entry = match words[..] {
                [] => continue,
                ["member", user] => parse_key(user).map(|user| {
                    list.members.insert(user, alias);
                }),
                ["owner", user] => parse_key(user).map(|user| {
                    list.owners.insert(user, alias);
                }),
                [
                    kind @ ("invite" | "owner-invite"),
                    code,
                    expires,
                    ref more @ ..,
                ] => parse_invite(kind == "owner-invite", expires, more).map(|invite| {
                    list.invites.insert(code.into(), invite);
                }),
                _ => None,
            };
            entry.with_context(|| format!("line {} is not usable", index + 1))?;
        }
        Ok(list)
    }
}

/// `more` is for how many people it is, if not for one, and who is barred.
fn parse_invite(owner: bool, expires: &str, more: &[&str]) -> Option<Invite> {
    let (people, barred) = more.split_first().unwrap_or((&"1", &[]));
    Some(Invite {
        expires: expires.parse().ok()?,
        owner,
        people: people.parse().ok().filter(|it| *it > 0)?,
        barred: barred
            .iter()
            .map(|it| parse_key(it))
            .collect::<Option<_>>()?,
    })
}

impl Display for List {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let users = |kind, users: &Users| -> Vec<String> {
            let line = |(user, alias): (&[u8; 32], &String)| match alias.as_str() {
                "" => format!("{kind} {}\n", hex(user)),
                alias => format!("{kind} {} # {alias}\n", hex(user)),
            };
            users.iter().map(line).collect()
        };
        let mut lines = users("member", &self.members);
        lines.extend(users("owner", &self.owners));
        lines.extend(self.invites.iter().map(|(code, invite)| {
            let kind = if invite.owner {
                "owner-invite"
            } else {
                "invite"
            };
            let mut line = format!("{kind} {code} {}", invite.expires);
            if invite.people > 1 || !invite.barred.is_empty() {
                line += &format!(" {}", invite.people);
            }
            for user in &invite.barred {
                line += &format!(" {}", hex(user));
            }
            line + "\n"
        }));
        lines.sort();
        f.write_str(&lines.concat())
    }
}

pub(crate) fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invites_work_once_until_they_expire_and_survive_restarts() {
        let store = Store::memory().unwrap();
        let open = |text: &'static str| Members::open(store.clone(), text);
        let now = SystemTime::now();
        let (ann, bob) = ([1; 32], [2; 32]);

        let members = open("").await.unwrap();
        let Open { code, expires, .. } = members.invite(new_code().unwrap(), 1, now).await.unwrap();
        let late = members
            .invite(new_code().unwrap(), 1, now)
            .await
            .unwrap()
            .code;
        assert!(members.redeem("", &ann, now).await.is_err());

        let members = open("").await.unwrap();
        members.redeem(&code, &ann, now).await.unwrap();
        assert!(members.redeem(&code, &bob, now).await.is_err());
        assert!(members.redeem(&late, &bob, expires).await.is_err());
        members.set_alias(&ann, "Ann B", now).await.unwrap();
        members.set_alias(&bob, "Bob", now).await.unwrap();

        let members = open("").await.unwrap();
        assert!(members.contains(&ann) && !members.contains(&bob));
        assert_eq!(members.users().0, [(ann, "Ann B".into())].into());
        let code = members
            .invite(new_code().unwrap(), 1, now)
            .await
            .unwrap()
            .code;
        assert!(members.invites(now).iter().any(|it| it.code == code));
        members.cancel(&code, now).await.unwrap();
        assert!(members.invites(now).iter().all(|it| it.code != code));
        assert!(members.cancel(&code, now).await.is_err());
        assert!(members.redeem(&code, &bob, now).await.is_err());
        members.remove(&ann, now).await.unwrap();
        assert!(!members.contains(&ann));

        let old = members.invite_owner().await.unwrap().unwrap();
        assert!(members.invites(now).iter().all(|it| it.code != old));
        assert!(members.cancel(&old, now).await.is_err());
        let code = members.invite_owner().await.unwrap().unwrap();
        assert!(members.redeem(&old, &ann, now).await.is_err());
        members.redeem(&code, &ann, now).await.unwrap();
        let members = open("").await.unwrap();
        assert!(members.is_owner(&ann) && members.contains(&ann));
        assert_eq!(members.invite_owner().await.unwrap(), None);

        // Someone else changed it.
        let other = open("").await.unwrap();
        let code = other
            .invite(new_code().unwrap(), 1, now)
            .await
            .unwrap()
            .code;
        members.redeem(&code, &bob, now).await.unwrap();
        assert!(members.contains(&ann) && members.contains(&bob));

        // What cannot be saved does not count.
        store.set(KEY, b"nonsense").await.unwrap();
        assert!(members.remove(&bob, now).await.is_err());
        assert!(members.contains(&bob));
        assert!(open("").await.is_err());
    }

    #[tokio::test]
    async fn an_invite_lets_in_as_many_as_it_is_for() {
        let store = Store::memory().unwrap();
        let open = || Members::open(store.clone(), "");
        let now = SystemTime::now();
        let (ann, bob, eve) = ([1; 32], [2; 32], [3; 32]);

        let members = open().await.unwrap();
        assert!(members.invite(new_code().unwrap(), 0, now).await.is_err());
        assert!(
            members
                .invite(new_code().unwrap(), MAX_INVITED + 1, now)
                .await
                .is_err()
        );
        let code = members
            .invite(new_code().unwrap(), 3, now)
            .await
            .unwrap()
            .code;
        members.redeem(&code, &ann, now).await.unwrap();
        members.redeem(&code, &ann, now).await.unwrap();
        assert_eq!(members.invites(now)[0].people, 2, "Ann counts once");

        // Whoever is removed does not come back with it, even if they were a
        // guest of a channel and no member.
        members.remove(&ann, now).await.unwrap();
        members.remove(&[4; 32], now).await.unwrap();
        assert!(members.redeem(&code, &[4; 32], now).await.is_err());
        let members = open().await.unwrap();
        assert!(members.redeem(&code, &ann, now).await.is_err());
        assert_eq!(members.invites(now)[0].people, 2);

        members.redeem(&code, &bob, now).await.unwrap();
        let members = open().await.unwrap();
        assert!(members.redeem(&code, &ann, now).await.is_err());
        members.redeem(&code, &eve, now).await.unwrap();
        assert!(members.invites(now).is_empty());
        assert!(members.redeem(&code, &[4; 32], now).await.is_err());

        let code = members
            .invite(new_code().unwrap(), 1, now)
            .await
            .unwrap()
            .code;
        members.redeem(&code, &ann, now).await.unwrap();
        assert!(members.contains(&ann), "a new invite is a new chance");
    }

    #[tokio::test]
    async fn a_list_is_taken_over_once() {
        let store = Store::memory().unwrap();
        let line = format!("member {} # Ann\n", hex(&[1; 32]));
        let members = Members::open(store.clone(), &line).await.unwrap();
        assert_eq!(members.users().0, [([1; 32], "Ann".into())].into());
        let now = SystemTime::now();
        members.remove(&[1; 32], now).await.unwrap();
        let members = Members::open(store.clone(), &line).await.unwrap();
        assert!(!members.contains(&[1; 32]));
        assert!(Members::open(store, "member nothex").await.is_err());
    }
}
