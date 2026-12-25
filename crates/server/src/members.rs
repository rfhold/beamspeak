//! Who was let in with an invite, kept in a file.

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use beamspeak_protocol::clean_alias;

use crate::hex;
use crate::trust::parse_key;

const LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Unused ones at the same time.
const MAX_INVITES: usize = 200;

/// The members of a server, and invites for more.
#[derive(Debug)]
pub struct Members {
    path: PathBuf,
    list: Mutex<List>,
}

/// With the alias each used last. Empty if there was none.
pub(crate) type Users = HashMap<[u8; 32], String>;

#[derive(Debug, Clone, Default, PartialEq)]
struct List {
    members: Users,
    owners: Users,
    invites: HashMap<String, Invite>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Invite {
    /// In seconds of Unix time.
    expires: u64,
    /// Whether it makes someone an owner.
    owner: bool,
}

impl Members {
    /// The file is created if missing. Edit it only while the server is not
    /// running.
    pub fn open(path: &Path) -> Result<Self> {
        let list = match fs::read_to_string(path) {
            Ok(text) => List::parse(&text)?,
            Err(err) if err.kind() == ErrorKind::NotFound => List::default(),
            Err(err) => return Err(err.into()),
        };
        // Better to fail now than at the first invite.
        list.save(path)?;
        Ok(Self {
            path: path.into(),
            list: Mutex::new(list),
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

    /// Unused codes with when they expire. Leaves out those that make owners.
    pub(crate) fn invites(&self, now: SystemTime) -> Vec<(String, SystemTime)> {
        let list = self.list.lock().unwrap();
        let usable = |invite: &Invite| !invite.owner && invite.expires > seconds(now);
        let invites = list.invites.iter().filter(|(_, invite)| usable(invite));
        invites
            .map(|(code, invite)| {
                let expires = UNIX_EPOCH + Duration::from_secs(invite.expires);
                (code.clone(), expires)
            })
            .collect()
    }

    /// Remembers what a member is called, for when they are not there.
    pub(crate) fn set_alias(&self, user: &[u8; 32], alias: &str, now: SystemTime) -> Result<()> {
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
    }

    /// A code that makes someone the first owner, if there is none yet. Any
    /// earlier one stops working.
    pub fn invite_owner(&self) -> Result<Option<String>> {
        if !self.list.lock().unwrap().owners.is_empty() {
            return Ok(None);
        }
        let now = SystemTime::now();
        self.change(now, |list| {
            list.invites.retain(|_, invite| !invite.owner);
            Ok(())
        })?;
        Ok(Some(self.add_invite(true, now)?.0))
    }

    /// Returns a code and when it expires.
    pub(crate) fn invite(&self, now: SystemTime) -> Result<(String, SystemTime)> {
        self.add_invite(false, now)
    }

    fn add_invite(&self, owner: bool, now: SystemTime) -> Result<(String, SystemTime)> {
        let mut code = [0; 16];
        getrandom::fill(&mut code)?;
        let (code, expires) = (hex(&code), now + LIFETIME);
        self.change(now, |list| {
            ensure!(list.invites.len() < MAX_INVITES, "too many unused invites");
            let expires = seconds(expires);
            list.invites.insert(code.clone(), Invite { expires, owner });
            Ok(())
        })?;
        Ok((code, expires))
    }

    pub(crate) fn remove(&self, user: &[u8; 32], now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            ensure!(list.members.remove(user).is_some(), "that is not a member");
            Ok(())
        })
    }

    pub(crate) fn cancel(&self, code: &str, now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            let invite = list.invites.remove(code);
            let is_open = invite.is_some_and(|invite| !invite.owner);
            ensure!(is_open, "that invite was already used or has expired");
            Ok(())
        })
    }

    /// Lets the user in if the code is good, which spends it.
    pub(crate) fn redeem(&self, code: &str, user: &[u8; 32], now: SystemTime) -> Result<()> {
        self.change(now, |list| {
            let invite = list.invites.remove(code);
            let invite = invite.context("this invite has expired or was already used")?;
            let list = if invite.owner {
                &mut list.owners
            } else {
                &mut list.members
            };
            list.insert(*user, String::new());
            Ok(())
        })
    }

    /// Changes the list only if that can also be saved.
    fn change(&self, now: SystemTime, change: impl FnOnce(&mut List) -> Result<()>) -> Result<()> {
        let mut list = self.list.lock().unwrap();
        let mut changed = list.clone();
        changed
            .invites
            .retain(|_, invite| invite.expires > seconds(now));
        change(&mut changed)?;
        if let Err(err) = changed.save(&self.path) {
            eprintln!("cannot save {}: {err:#}", self.path.display());
            bail!("the server cannot save its list of members");
        }
        *list = changed;
        Ok(())
    }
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
                [kind @ ("invite" | "owner-invite"), code, expires] => {
                    expires.parse().ok().map(|expires| {
                        let owner = kind == "owner-invite";
                        list.invites.insert(code.into(), Invite { expires, owner });
                    })
                }
                _ => None,
            };
            entry.with_context(|| format!("line {} is not usable", index + 1))?;
        }
        Ok(list)
    }

    fn save(&self, path: &Path) -> Result<()> {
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
            format!("{kind} {code} {}\n", invite.expires)
        }));
        lines.sort();
        // Never leaves half a file behind.
        let draft = path.with_extension("draft");
        let mut options = fs::OpenOptions::new();
        // Whoever reads the codes could use them.
        options.write(true).create(true).truncate(true).mode(0o600);
        let mut file = options.open(&draft)?;
        file.write_all(lines.concat().as_bytes())?;
        file.sync_all()?;
        Ok(fs::rename(&draft, path)?)
    }
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_work_once_until_they_expire_and_survive_restarts() {
        let directory =
            std::env::temp_dir().join(format!("beamspeak-members-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("members");
        let now = SystemTime::now();
        let (ann, bob) = ([1; 32], [2; 32]);

        let members = Members::open(&path).unwrap();
        let (code, expires) = members.invite(now).unwrap();
        let (late, _) = members.invite(now).unwrap();
        assert!(members.redeem("", &ann, now).is_err());

        let members = Members::open(&path).unwrap();
        members.redeem(&code, &ann, now).unwrap();
        assert!(members.redeem(&code, &bob, now).is_err());
        assert!(members.redeem(&late, &bob, expires).is_err());
        members.set_alias(&ann, "Ann B", now).unwrap();
        members.set_alias(&bob, "Bob", now).unwrap();

        let members = Members::open(&path).unwrap();
        assert!(members.contains(&ann) && !members.contains(&bob));
        assert_eq!(members.users().0, [(ann, "Ann B".into())].into());
        let (code, _) = members.invite(now).unwrap();
        assert!(members.invites(now).iter().any(|(open, _)| *open == code));
        members.cancel(&code, now).unwrap();
        assert!(members.invites(now).iter().all(|(open, _)| *open != code));
        assert!(members.cancel(&code, now).is_err());
        assert!(members.redeem(&code, &bob, now).is_err());
        members.remove(&ann, now).unwrap();
        assert!(!members.contains(&ann));

        let old = members.invite_owner().unwrap().unwrap();
        assert!(members.invites(now).iter().all(|(open, _)| *open != old));
        assert!(members.cancel(&old, now).is_err());
        let code = members.invite_owner().unwrap().unwrap();
        assert!(members.redeem(&old, &ann, now).is_err());
        members.redeem(&code, &ann, now).unwrap();
        let members = Members::open(&path).unwrap();
        assert!(members.is_owner(&ann) && members.contains(&ann));
        assert_eq!(members.invite_owner().unwrap(), None);

        // What cannot be saved does not count.
        fs::remove_dir_all(&directory).unwrap();
        assert!(members.invite(now).is_err());
        assert!(List::parse("member nothex").is_err());
    }
}
