//! What the owners let people do, beyond talking.

use anyhow::{Context, Result};
use beamspeak_protocol as pb;
use beamspeak_protocol::Body;
use beamspeak_store::Store;
use serde::{Deserialize, Serialize};

use crate::Shared;
use crate::access::{Standing, User};
use crate::connection::{Refusal, refuse};
use crate::hub::Hub;
use crate::talk::{Talker, or_unsaved};

const KEY: &str = "rules";
const GIB: u64 = 1024 * 1024 * 1024;

/// Who may do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Allowed {
    Nobody,
    /// Not guests of single channels.
    Members,
    Everyone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub sharing: Allowed,
    pub files: Allowed,
    /// How much all files may take, in bytes.
    pub file_space: u64,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            sharing: Allowed::Members,
            files: Allowed::Members,
            file_space: 5 * GIB,
        }
    }
}

impl Allowed {
    fn includes(self, standing: Standing) -> bool {
        match self {
            Self::Nobody => false,
            Self::Members => standing != Standing::Outsider,
            Self::Everyone => true,
        }
    }

    fn parse(value: i32) -> Result<Self, Refusal> {
        match pb::Allowed::try_from(value) {
            Ok(pb::Allowed::Nobody) => Ok(Self::Nobody),
            Ok(pb::Allowed::Members) => Ok(Self::Members),
            Ok(pb::Allowed::Everyone) => Ok(Self::Everyone),
            _ => refuse("invalid_rules", "say who may do that"),
        }
    }

    fn describe(self) -> i32 {
        let allowed = match self {
            Self::Nobody => pb::Allowed::Nobody,
            Self::Members => pb::Allowed::Members,
            Self::Everyone => pb::Allowed::Everyone,
        };
        allowed.into()
    }
}

impl Permissions {
    /// What an owner decided, or else `first`.
    pub async fn load(store: Option<&Store>, first: Self) -> Result<Self> {
        let Some(store) = store else {
            return Ok(first);
        };
        match store.get(KEY).await? {
            Some(entry) => serde_json::from_slice(&entry.value).context("the stored rules"),
            None => Ok(first),
        }
    }
}

impl Shared {
    pub fn rules(&self) -> Permissions {
        *self.rules.lock().unwrap()
    }

    pub fn allowances(&self, user: &User) -> pb::Allowances {
        let (rules, standing) = (self.rules(), self.standing(user));
        let has_files = self.files.is_some();
        pb::Allowances {
            share: self.video.is_some() && rules.sharing.includes(standing),
            send_files: has_files && rules.files.includes(standing),
            max_file_bytes: if has_files { pb::MAX_FILE_BYTES } else { 0 },
        }
    }

    /// Also ends what someone may no longer do.
    pub fn tell_allowances(&self, hub: &mut Hub) {
        hub.tell_each(|user| Body::Allowances(self.allowances(user)));
        hub.check_shares(|user| self.allowances(user).share);
    }
}

impl Talker {
    pub async fn show_rules(&self) -> Result<(), Refusal> {
        self.check_rules_owner()?;
        let rules = self.shared.rules();
        let used = match &self.shared.files {
            Some(files) => files.used().await,
            None => 0,
        };
        let rules = pb::ServerRules {
            sharing: rules.sharing.describe(),
            files: rules.files.describe(),
            file_space: rules.file_space,
            file_space_used: used,
        };
        self.member.outbox.send(0, Body::ServerRules(rules));
        Ok(())
    }

    pub async fn set_rules(&self, rules: pb::ServerRules) -> Result<(), Refusal> {
        self.check_rules_owner()?;
        let shared = &self.shared;
        let Some(store) = &shared.config.store else {
            return refuse("no_store", "this server cannot remember rules");
        };
        let rules = Permissions {
            sharing: Allowed::parse(rules.sharing)?,
            files: Allowed::parse(rules.files)?,
            file_space: rules.file_space,
        };
        let value = serde_json::to_vec(&rules).map_err(Into::into);
        or_unsaved(store.set(KEY, &or_unsaved(value)?).await)?;
        *shared.rules.lock().unwrap() = rules;
        shared.tell_allowances(&mut shared.hub.lock().unwrap());
        Ok(())
    }

    fn check_rules_owner(&self) -> Result<(), Refusal> {
        match self.is_owner() {
            true => Ok(()),
            false => refuse("not_allowed", "only the server's owners may do that"),
        }
    }
}
