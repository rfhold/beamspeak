use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use beamspeak_protocol::is_name;
use beamspeak_store::{ABSENT, ATTEMPTS, PREKEY_GENERATION, Store as Values};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use webauthn_rs::prelude::{Passkey, Uuid};

use crate::contacts::Contacts;
use crate::import;

/// The ones linked first make room for more.
const MAX_DEVICES: usize = 50;
const MAX_AGENTS: usize = 50;
/// How long an agent can stay away, in seconds.
const AGENT_LIFETIME: i64 = 90 * 24 * 60 * 60;
/// How long the previous token of an agent still works, in seconds, because the
/// answer with the new one may have been lost.
const GRACE: i64 = 60;
/// How long servers can learn that an account is gone.
const DELETED_LIFETIME: Duration = Duration::from_secs(366 * 24 * 60 * 60);

/// Everything about an account is one value, so that it changes all at once.
/// Other values lead there from its name, passkeys, devices and recovery codes.
/// They count only if the account agrees.
#[derive(Clone)]
pub struct Store(Values, [u8; 32]);

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub id: [u8; 32],
    pub name: String,
    /// Whether nobody else can have the name. If not, they have to choose one.
    pub named: bool,
    pub blocked: bool,
}

/// In the order in which they were added, as are the lists in it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Record {
    pub name: String,
    #[serde(default)]
    pub named: bool,
    pub blocked: bool,
    pub passkeys: Vec<StoredPasskey>,
    pub devices: Vec<Device>,
    pub recovery: Option<Recovery>,
    #[serde(default)]
    pub agents: Vec<Agent>,
    #[serde(default)]
    pub(crate) generation: [u8; 32],
    #[serde(default)]
    pub(crate) contacts: Contacts,
}

/// Something that may act for the account on one server. Several can have the
/// same name, such as one program on two machines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    /// Random, 64 hexadecimal digits.
    pub id: String,
    pub name: String,
    /// The program, by its own account.
    pub app: String,
    pub client_id: String,
    pub resource: String,
    pub added: i64,
    renewed: i64,
    /// Digests of the token that gets the next one, and of the one before.
    token: String,
    previous: String,
    /// Makes each token from the one before, so that asking twice at once gets
    /// the same.
    seed: String,
}

/// Times are Unix time in seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredPasskey {
    pub passkey: Passkey,
    pub added: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub key: [u8; 32],
    pub name: String,
    pub added: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prekeys: Vec<(u64, [u8; 32])>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Recovery {
    pub code: String,
    pub expires: i64,
}

/// How passkeys refer to an account. They have no room for all of it.
pub fn handle(account: &[u8; 32]) -> Uuid {
    Uuid::from_slice(&account[..16]).expect("16 bytes")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i| u8::from_str_radix(&text[i..i + 2], 16).ok();
    (0..text.len()).step_by(2).map(byte).collect()
}

fn parse_id(text: &str) -> Option<[u8; 32]> {
    parse_hex(text)?.try_into().ok()
}

fn seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn account_key(id: &[u8; 32]) -> String {
    format!("account.{}", hex(id))
}

fn passkey_key(id: &[u8]) -> String {
    format!("passkey.{}", hex(id))
}

/// Not a name for anyone, as people would take it for something else.
const RESERVED: [&str; 5] = ["admin", "beamspeak", "channel", "everyone", "here"];

/// Fails if nobody can have this name.
fn name_key(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let good = is_name(name) && !RESERVED.contains(&lower.as_str());
    good.then(|| format!("name.{lower}"))
}

fn device_key(key: &[u8]) -> String {
    format!("device.{}", hex(key))
}

impl Record {
    fn account(&self, id: [u8; 32]) -> Account {
        Account {
            id,
            name: self.name.clone(),
            named: self.named,
            blocked: self.blocked,
        }
    }

    /// The values that should lead to it.
    fn leads(&self) -> Vec<String> {
        let passkeys = self.passkeys.iter().map(|it| passkey_key(it.id()));
        let devices = self.devices.iter().map(|it| device_key(&it.key));
        passkeys.chain(devices).collect()
    }
}

impl Agent {
    fn lasts(&self, now: i64) -> bool {
        now - self.renewed < AGENT_LIFETIME
    }
}

fn digest(secret: &str) -> String {
    hex(&Sha256::digest(secret))
}

impl StoredPasskey {
    fn new(passkey: &Passkey) -> Self {
        Self {
            passkey: passkey.clone(),
            added: seconds(SystemTime::now()),
        }
    }

    fn id(&self) -> &[u8] {
        self.passkey.cred_id().as_ref()
    }
}

impl Store {
    pub fn values(&self) -> &Values {
        &self.0
    }

    /// At a place as in [`beamspeak_store::Store::open`]. Takes over the
    /// accounts in the database at `old`, if there is one, the first time.
    pub async fn open(place: &str, old: &Path) -> Result<Self> {
        Self::start(Values::open(place).await?, old).await
    }

    pub(crate) async fn start(values: Values, old: &Path) -> Result<Self> {
        if values.get(PREKEY_GENERATION).await?.is_none() {
            values
                .put(PREKEY_GENERATION, &crate::random()?, ABSENT, None)
                .await?;
        }
        let generation = values
            .get(PREKEY_GENERATION)
            .await?
            .context("missing device key generation")?;
        let store = Self(values, generation.value.as_slice().try_into()?);
        // Tells a store that nobody has used yet from one with a mistyped name,
        // which is no good to back up.
        if store.0.get("started").await?.is_none() {
            store.0.set("started", b"").await?;
        }
        let done = "imported.accounts";
        if old.exists() && store.0.get(done).await?.is_none() {
            let accounts = import::read(old).with_context(|| old.display().to_string())?;
            for (id, record) in &accounts {
                for lead in record.leads() {
                    store.0.put(&lead, hex(id).as_bytes(), ABSENT, None).await?;
                }
                let value = serde_json::to_vec(record)?;
                store.0.put(&account_key(id), &value, ABSENT, None).await?;
            }
            store.0.set(done, b"").await?;
            println!("took over {} accounts", accounts.len());
        }
        store.claim_names().await?;
        Ok(store)
    }

    /// Names used not to be unique. The oldest account keeps its name, and
    /// everyone else with the same one has to choose another.
    async fn claim_names(&self) -> Result<()> {
        let done = "claimed.names";
        if self.0.get(done).await?.is_some() {
            return Ok(());
        }
        let mut accounts = Vec::new();
        for account in self.accounts().await? {
            let first = self.passkeys(&account.id).await?;
            accounts.push((first.first().map(|it| it.added), account));
        }
        accounts.sort_by_key(|(added, account)| (added.unwrap_or(i64::MAX), account.id));
        for (_, account) in accounts {
            if !self.rename(&account.id, &account.name).await? {
                println!("{} has to choose another name", account.name);
            }
        }
        self.0.set(done, b"").await?;
        Ok(())
    }

    pub(crate) async fn load(&self, id: &[u8; 32]) -> Result<Option<(Record, u64)>> {
        let entry = self.0.get(&account_key(id)).await?;
        let read = |entry: beamspeak_store::Entry| {
            let mut record: Record = serde_json::from_slice(&entry.value)?;
            // A restored queue may include keys already consumed since the backup.
            if record.generation != self.1 {
                for device in &mut record.devices {
                    device.prekeys.clear();
                }
                record.generation = self.1;
            }
            anyhow::Ok((record, entry.revision))
        };
        entry.map(read).transpose()
    }

    /// The account to which this other value leads.
    pub(crate) async fn follow(&self, key: &str) -> Result<Option<([u8; 32], Record)>> {
        let Some(entry) = self.0.get(key).await? else {
            return Ok(None);
        };
        let id = std::str::from_utf8(&entry.value).ok().and_then(parse_id);
        let id = id.with_context(|| format!("{key} leads nowhere"))?;
        Ok(self.load(&id).await?.map(|(record, _)| (id, record)))
    }

    /// Changes an account unless `change` returns `None`, and returns what that
    /// does.
    pub(crate) async fn change<T>(
        &self,
        id: &[u8; 32],
        change: impl Fn(&mut Record) -> Option<T>,
    ) -> Result<Option<T>> {
        for _ in 0..ATTEMPTS {
            let Some((mut record, revision)) = self.load(id).await? else {
                return Ok(None);
            };
            let Some(result) = change(&mut record) else {
                return Ok(None);
            };
            let value = serde_json::to_vec(&record)?;
            let key = account_key(id);
            let saved = self.0.put(&key, &value, revision, None).await?;
            if saved.is_some() {
                return Ok(Some(result));
            }
        }
        bail!("an account keeps changing")
    }

    /// Removes a value that leads to this account.
    pub(crate) async fn unlead(&self, key: &str, account: &[u8; 32]) -> Result<()> {
        if let Some(entry) = self.0.get(key).await?
            && entry.value == hex(account).as_bytes()
        {
            self.0.delete(key, entry.revision).await?;
        }
        Ok(())
    }

    pub async fn account(&self, id: &[u8; 32]) -> Result<Option<Account>> {
        let found = self.load(id).await?;
        Ok(found.map(|(record, _)| record.account(*id)))
    }

    /// Everyone, by name.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        let mut accounts = Vec::new();
        for key in self.0.keys("account").await? {
            let id = key.strip_prefix("account.").and_then(parse_id);
            let id = id.with_context(|| format!("{key} is no account"))?;
            accounts.extend(self.account(&id).await?);
        }
        accounts.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        Ok(accounts)
    }

    pub async fn add_account(&self, id: &[u8; 32], name: &str, passkey: &Passkey) -> Result<()> {
        let record = Record {
            name: name.into(),
            passkeys: vec![StoredPasskey::new(passkey)],
            ..Default::default()
        };
        self.lead_from_passkey(id, passkey).await?;
        let value = serde_json::to_vec(&record)?;
        let added = self.0.put(&account_key(id), &value, ABSENT, None).await?;
        ensure!(added.is_some(), "there is such an account");
        Ok(())
    }

    #[cfg(feature = "review")]
    pub(crate) async fn sample(&self, name: &str) -> Result<[u8; 32]> {
        let id = crate::random()?;
        let value = serde_json::to_vec(&Record::default())?;
        let added = self.0.put(&account_key(&id), &value, ABSENT, None).await?;
        ensure!(added.is_some(), "duplicate sample account");
        ensure!(self.rename(&id, name).await?, "sample name unavailable");
        Ok(id)
    }

    pub async fn is_free(&self, name: &str) -> Result<bool> {
        let Some(key) = name_key(name) else {
            return Ok(false);
        };
        Ok(self.0.get(&key).await?.is_none())
    }

    /// Returns whether they can have this name.
    pub async fn rename(&self, id: &[u8; 32], name: &str) -> Result<bool> {
        let Some(key) = name_key(name) else {
            return Ok(false);
        };
        let value = hex(id);
        let taken = self.0.put(&key, value.as_bytes(), ABSENT, None).await?;
        if taken.is_none() {
            // It may be theirs, but for the case of its letters.
            let current = self.0.get(&key).await?;
            if current.is_none_or(|it| it.value != value.as_bytes()) {
                return Ok(false);
            }
        }
        let renamed = self.change(id, |record| {
            let old = std::mem::replace(&mut record.name, name.into());
            let was_named = std::mem::replace(&mut record.named, true);
            Some(was_named.then_some(old))
        });
        let old = renamed.await?.context("there is no such account")?;
        if let Some(old) = old.and_then(|old| name_key(&old)).filter(|old| *old != key) {
            self.unlead(&old, id).await?;
        }
        Ok(true)
    }

    /// Never takes a passkey from another account.
    async fn lead_from_passkey(&self, account: &[u8; 32], passkey: &Passkey) -> Result<()> {
        let key = passkey_key(passkey.cred_id().as_ref());
        let account = hex(account);
        let led = self.0.put(&key, account.as_bytes(), ABSENT, None).await?;
        ensure!(led.is_some(), "there is such a passkey");
        Ok(())
    }

    pub async fn block(&self, id: &[u8; 32], blocked: bool) -> Result<()> {
        self.change(id, |record| {
            record.blocked = blocked;
            Some(())
        })
        .await?;
        Ok(())
    }

    /// Deletes everything about an account. Its name is free again.
    pub async fn delete_account(&self, id: &[u8; 32]) -> Result<()> {
        for _ in 0..ATTEMPTS {
            let Some((record, revision)) = self.load(id).await? else {
                return Ok(());
            };
            // The account comes last, so that trying again finishes this.
            let mut leads = record.leads();
            leads.extend(name_key(&record.name));
            let recovery = record.recovery.as_ref();
            leads.extend(recovery.and_then(|it| recovery_key(&it.code).ok()));
            leads.extend(contact_key(&record.contacts.code).ok());
            for other in record.contacts.others() {
                self.leave_contact(id, &other, true).await?;
            }
            for lead in leads {
                self.unlead(&lead, id).await?;
            }
            let now = seconds(SystemTime::now()).to_string();
            let mark = format!("deleted.{}", hex(id));
            let lifetime = Some(DELETED_LIFETIME);
            self.0.put(&mark, now.as_bytes(), ABSENT, lifetime).await?;
            if self.0.delete(&account_key(id), revision).await? {
                return Ok(());
            }
        }
        bail!("an account keeps changing")
    }

    /// The ids of accounts that were deleted before `end`.
    pub async fn deleted(&self, end: SystemTime) -> Result<Vec<String>> {
        let mut deleted = Vec::new();
        for key in self.0.keys("deleted").await? {
            let Some(entry) = self.0.get(&key).await? else {
                continue;
            };
            let time: i64 = std::str::from_utf8(&entry.value)?.parse()?;
            if time < seconds(end) {
                deleted.extend(key.strip_prefix("deleted.").map(String::from));
            }
        }
        Ok(deleted)
    }

    pub async fn passkeys(&self, account: &[u8; 32]) -> Result<Vec<StoredPasskey>> {
        let found = self.load(account).await?;
        Ok(found.map(|(it, _)| it.passkeys).unwrap_or_default())
    }

    /// A passkey and its account.
    pub async fn passkey(&self, id: &[u8]) -> Result<Option<([u8; 32], Passkey)>> {
        let Some((account, record)) = self.follow(&passkey_key(id)).await? else {
            return Ok(None);
        };
        let passkey = record.passkeys.into_iter().find(|it| it.id() == id);
        Ok(passkey.map(|it| (account, it.passkey)))
    }

    pub async fn add_passkey(&self, account: &[u8; 32], passkey: &Passkey) -> Result<()> {
        self.lead_from_passkey(account, passkey).await?;
        let added = self.change(account, |record| {
            record.passkeys.push(StoredPasskey::new(passkey));
            Some(())
        });
        added.await?.context("there is no such account")
    }

    pub async fn update_passkey(&self, account: &[u8; 32], passkey: &Passkey) -> Result<()> {
        self.change(account, |record| {
            let mut passkeys = record.passkeys.iter_mut();
            let old = passkeys.find(|it| it.passkey.cred_id() == passkey.cred_id())?;
            old.passkey = passkey.clone();
            Some(())
        })
        .await?;
        Ok(())
    }

    /// Fails to remove the last one, and those of others.
    pub async fn remove_passkey(&self, account: &[u8; 32], id: &[u8]) -> Result<bool> {
        let removed = self.change(account, |record| {
            let index = record.passkeys.iter().position(|it| it.id() == id)?;
            (record.passkeys.len() > 1).then(|| drop(record.passkeys.remove(index)))
        });
        let removed = removed.await?.is_some();
        if removed {
            self.unlead(&passkey_key(id), account).await?;
        }
        Ok(removed)
    }

    pub async fn devices(&self, account: &[u8; 32]) -> Result<Vec<Device>> {
        let found = self.load(account).await?;
        Ok(found.map(|(it, _)| it.devices).unwrap_or_default())
    }

    /// The account that a device is linked to.
    pub async fn device_account(&self, key: &[u8; 32]) -> Result<Option<Account>> {
        Ok(self.linked_device(key).await?.map(|(account, _)| account))
    }

    pub(crate) async fn linked_device(&self, key: &[u8; 32]) -> Result<Option<(Account, usize)>> {
        Ok(self
            .follow(&device_key(key))
            .await?
            .and_then(|(id, record)| {
                let device = record.devices.iter().find(|it| it.key == *key)?;
                let now = seconds(SystemTime::now()) as u64;
                let available = device.prekeys.iter().filter(|it| it.0 > now).count();
                Some((record.account(id), available))
            }))
    }

    pub(crate) async fn leads_to(&self, key: &[u8], account: &[u8; 32]) -> Result<bool> {
        let entry = self.0.get(&device_key(key)).await?;
        Ok(entry.is_some_and(|it| it.value == hex(account).as_bytes()))
    }

    /// Links a device, taking it from any other account.
    pub async fn link_device(&self, account: &[u8; 32], key: &[u8; 32], name: &str) -> Result<()> {
        let device = Device {
            key: *key,
            name: name.into(),
            added: seconds(SystemTime::now()),
            prekeys: Vec::new(),
        };
        let previous = self.device_account(key).await?;
        let dropped = self.change(account, |record| {
            let mut linked = device.clone();
            if let Some(index) = record.devices.iter().position(|it| it.key == *key) {
                linked.prekeys = record.devices.remove(index).prekeys;
            }
            record.devices.push(linked);
            let extra = record.devices.len().saturating_sub(MAX_DEVICES);
            Some(record.devices.drain(..extra).collect::<Vec<_>>())
        });
        let dropped = dropped.await?.context("there is no such account")?;
        let lead = device_key(key);
        self.0.set(&lead, hex(account).as_bytes()).await?;
        for device in dropped {
            self.unlead(&device_key(&device.key), account).await?;
        }
        if let Some(previous) = previous.filter(|it| it.id != *account) {
            self.remove_device(&previous.id, key).await?;
        }
        Ok(())
    }

    pub async fn remove_device(&self, account: &[u8; 32], key: &[u8]) -> Result<()> {
        self.change(account, |record| {
            record.devices.retain(|it| it.key != key);
            Some(())
        })
        .await?;
        self.unlead(&device_key(key), account).await
    }

    pub async fn agents(&self, account: &[u8; 32]) -> Result<Vec<Agent>> {
        let found = self.load(account).await?;
        let now = seconds(SystemTime::now());
        let mut agents = found.map(|(it, _)| it.agents).unwrap_or_default();
        agents.retain(|it| it.lasts(now));
        Ok(agents)
    }

    /// Returns the agent and the token that renews it.
    pub async fn add_agent(
        &self,
        account: &[u8; 32],
        name: &str,
        app: &str,
        client_id: &str,
        resource: &str,
    ) -> Result<(Agent, String)> {
        let now = seconds(SystemTime::now());
        let (id, secret) = (hex(&crate::random()?), hex(&crate::random()?));
        let agent = Agent {
            name: name.into(),
            app: app.into(),
            client_id: client_id.into(),
            resource: resource.into(),
            added: now,
            renewed: now,
            token: digest(&secret),
            previous: String::new(),
            seed: hex(&crate::random()?),
            id,
        };
        let added = self.change(account, |record| {
            record.agents.retain(|it| it.lasts(now));
            record.agents.push(agent.clone());
            let extra = record.agents.len().saturating_sub(MAX_AGENTS);
            record.agents.drain(..extra);
            Some(())
        });
        added.await?.context("there is no such account")?;
        let token = format!("{}.{}.{secret}", hex(account), agent.id);
        Ok((agent, token))
    }

    /// Trades an agent's token for a new one. Whoever comes with an old one
    /// may have stolen it, or the other one was stolen, so that ends the agent.
    pub async fn renew_agent(
        &self,
        token: &str,
        client_id: &str,
        now: SystemTime,
    ) -> Result<Option<([u8; 32], Agent, String)>> {
        let mut parts = token.split('.');
        let (Some(account), Some(id), Some(secret), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(None);
        };
        let Some(account) = parse_id(account) else {
            return Ok(None);
        };
        let (now, used) = (seconds(now), digest(secret));
        let renewed = self.change(&account, |record| {
            let index = record.agents.iter().position(|it| it.id == id)?;
            let agent = &mut record.agents[index];
            if agent.client_id != client_id {
                return None;
            }
            let is_current = agent.token == used;
            let is_late = agent.previous == used && now - agent.renewed <= GRACE;
            if !agent.lasts(now) || !is_current && !is_late {
                record.agents.remove(index);
                return Some(None);
            }
            let next = digest(&format!("{}.{secret}", agent.seed));
            if is_current {
                agent.renewed = now;
                agent.previous = used.clone();
                agent.token = digest(&next);
            }
            Some(Some((agent.clone(), next)))
        });
        let renewed = renewed.await?.flatten();
        Ok(renewed.map(|(agent, next)| {
            let token = format!("{}.{id}.{next}", hex(&account));
            (account, agent, token)
        }))
    }

    pub async fn remove_agent(&self, account: &[u8; 32], id: &str) -> Result<()> {
        self.change(account, |record| {
            record.agents.retain(|it| it.id != id);
            Some(())
        })
        .await?;
        Ok(())
    }

    /// Makes a code that lets someone add a passkey to this account. Earlier
    /// ones stop working.
    pub async fn add_recovery(&self, account: &[u8; 32], expires: SystemTime) -> Result<String> {
        let code = hex(&crate::random()?);
        let recovery = Recovery {
            code: code.clone(),
            expires: seconds(expires),
        };
        let left = expires.duration_since(SystemTime::now());
        let left = left.unwrap_or_default() + Duration::from_secs(1);
        let (key, id) = (recovery_key(&code)?, hex(account));
        self.0.put(&key, id.as_bytes(), ABSENT, Some(left)).await?;
        let added = self.change(account, |record| {
            record.recovery = Some(recovery.clone());
            Some(())
        });
        added.await?.context("there is no such account")?;
        Ok(code)
    }

    pub async fn recovery(&self, code: &str, now: SystemTime) -> Result<Option<Account>> {
        let Ok(key) = recovery_key(code) else {
            return Ok(None);
        };
        let good = |it: &Recovery| it.code == code && it.expires > seconds(now);
        let found = self.follow(&key).await?;
        let found = found.filter(|(_, record)| record.recovery.as_ref().is_some_and(good));
        Ok(found.map(|(id, record)| record.account(id)))
    }

    /// Returns whether it was still good. Only one can succeed.
    pub async fn spend_recovery(&self, account: &[u8; 32], code: &str) -> Result<bool> {
        let spent = self.change(account, |record| {
            record.recovery.take().filter(|it| it.code == code)
        });
        Ok(spent.await?.is_some())
    }
}

/// Codes come from links, so they may be anything.
fn recovery_key(code: &str) -> Result<String> {
    ensure!(parse_id(code).is_some(), "that is not a code");
    Ok(format!("recovery.{code}"))
}

/// As [`recovery_key`], for the links with which people become contacts.
pub(crate) fn contact_key(code: &str) -> Result<String> {
    let is_code = parse_hex(code).is_some_and(|it| it.len() == 16);
    ensure!(is_code, "that is not a code");
    Ok(format!("contact.{code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (Store, [u8; 32], [u8; 32]) {
        let store = Store(Values::memory().unwrap(), [7; 32]);
        for (id, name) in [([1; 32], "Ann"), ([2; 32], "Bob")] {
            let record = Record {
                name: name.into(),
                ..Default::default()
            };
            let value = serde_json::to_vec(&record).unwrap();
            store.0.set(&account_key(&id), &value).await.unwrap();
        }
        (store, [1; 32], [2; 32])
    }

    #[tokio::test]
    async fn a_device_belongs_to_one_account() {
        let (store, ann, bob) = store().await;
        let device = [9; 32];
        store.link_device(&ann, &device, "Phone").await.unwrap();
        store.link_device(&bob, &device, "Phone").await.unwrap();
        let account = store.device_account(&device).await.unwrap().unwrap();
        assert_eq!(account.name, "Bob");
        assert!(store.devices(&ann).await.unwrap().is_empty());
        // Too late, as it is not theirs any more.
        store.remove_device(&ann, &device).await.unwrap();
        assert!(store.device_account(&device).await.unwrap().is_some());
        store.remove_device(&bob, &device).await.unwrap();
        assert_eq!(store.device_account(&device).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_oldest_device_makes_room() {
        let (store, ann, _) = store().await;
        for i in 0..=MAX_DEVICES as u8 {
            store.link_device(&ann, &[i; 32], "Phone").await.unwrap();
        }
        assert_eq!(store.devices(&ann).await.unwrap().len(), MAX_DEVICES);
        assert_eq!(store.device_account(&[0; 32]).await.unwrap(), None);
        assert!(store.device_account(&[1; 32]).await.unwrap().is_some());
        assert_eq!(store.0.keys("device").await.unwrap().len(), MAX_DEVICES);
    }

    #[tokio::test]
    async fn recovery_codes_work_once_and_only_the_latest() {
        let (store, ann, _) = store().await;
        let now = SystemTime::now();
        let end = now + Duration::from_secs(60);
        let old = store.add_recovery(&ann, end).await.unwrap();
        let code = store.add_recovery(&ann, end).await.unwrap();
        assert_eq!(store.recovery(&old, now).await.unwrap(), None);
        assert_eq!(store.recovery("a.b *", now).await.unwrap(), None);
        assert_eq!(store.recovery(&code, end).await.unwrap(), None);
        let account = store.recovery(&code, now).await.unwrap().unwrap();
        assert_eq!(account.id, ann);
        assert!(!store.spend_recovery(&ann, &old).await.unwrap());
        assert!(store.spend_recovery(&ann, &code).await.unwrap());
        assert!(!store.spend_recovery(&ann, &code).await.unwrap());
        assert_eq!(store.recovery(&code, now).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_name_belongs_to_one_account() {
        let (store, ann, bob) = store().await;
        store.claim_names().await.unwrap();
        assert!(!store.is_free("ann").await.unwrap());
        assert!(!store.rename(&bob, "ANN").await.unwrap());
        assert!(!store.rename(&bob, "a b").await.unwrap());
        assert!(!store.rename(&bob, "Everyone").await.unwrap());
        assert!(store.rename(&ann, "ANN").await.unwrap());
        assert!(store.rename(&ann, "Anna").await.unwrap());
        assert!(store.is_free("Ann").await.unwrap());
        assert!(store.rename(&bob, "Ann").await.unwrap());
        assert!(store.is_free("bob").await.unwrap());
    }

    #[tokio::test]
    async fn of_two_with_one_name_the_first_keeps_it() {
        let (store, ann, bob) = store().await;
        let twin = |record: &mut Record| {
            record.name = "ann".into();
            Some(())
        };
        store.change(&bob, twin).await.unwrap();
        store.claim_names().await.unwrap();
        assert!(store.account(&ann).await.unwrap().unwrap().named);
        assert!(!store.account(&bob).await.unwrap().unwrap().named);
        assert!(store.rename(&bob, "Bob").await.unwrap());
        assert!(store.account(&bob).await.unwrap().unwrap().named);
    }

    #[tokio::test]
    async fn a_stolen_token_ends_the_agent() {
        let (store, ann, _) = store().await;
        let now = SystemTime::now();
        let later = now + Duration::from_secs(GRACE as u64 + 2);
        let add = || store.add_agent(&ann, "claude", "Claude", "app", "https://a/mcp");
        let renew = async |token: &str, now| {
            let renewed = store.renew_agent(token, "app", now).await.unwrap();
            renewed.map(|(_, _, token)| token)
        };
        let (_, first) = add().await.unwrap();
        assert_eq!(store.renew_agent(&first, "other", now).await.unwrap(), None);
        let second = renew(&first, now).await.unwrap();
        // The answer was lost, so it asks once more.
        assert_eq!(renew(&first, now).await.as_ref(), Some(&second));
        let third = renew(&second, later).await.unwrap();
        assert_eq!(renew(&first, later).await, None);
        assert_eq!(renew(&third, later).await, None);
        assert!(store.agents(&ann).await.unwrap().is_empty());

        let (agent, token) = add().await.unwrap();
        let next = renew(&token, later).await.unwrap();
        store.remove_agent(&ann, &agent.id).await.unwrap();
        assert_eq!(renew(&next, later).await, None);
        let (_, token) = add().await.unwrap();
        let too_late = now + Duration::from_secs(AGENT_LIFETIME as u64 + 1);
        assert_eq!(renew(&token, too_late).await, None);
        assert_eq!(renew("a.b.c", now).await, None);
    }

    #[tokio::test]
    async fn nothing_is_left_of_a_deleted_account() {
        let (store, ann, bob) = store().await;
        store.claim_names().await.unwrap();
        store.link_device(&ann, &[9; 32], "Phone").await.unwrap();
        store.link_device(&bob, &[8; 32], "Phone").await.unwrap();
        let now = SystemTime::now();
        let later = now + Duration::from_secs(60);
        let code = store.add_recovery(&ann, later).await.unwrap();
        let added = store.add_agent(&ann, "claude", "Claude", "app", "https://a/mcp");
        let (_, token) = added.await.unwrap();

        store.delete_account(&ann).await.unwrap();
        store.delete_account(&ann).await.unwrap();
        assert_eq!(store.account(&ann).await.unwrap(), None);
        assert_eq!(store.device_account(&[9; 32]).await.unwrap(), None);
        assert_eq!(store.recovery(&code, now).await.unwrap(), None);
        assert_eq!(store.renew_agent(&token, "app", now).await.unwrap(), None);
        for kind in ["account", "name", "device"] {
            assert_eq!(store.0.keys(kind).await.unwrap().len(), 1, "only Bob's");
        }
        assert!(store.0.keys("recovery").await.unwrap().is_empty());
        assert!(store.rename(&bob, "Ann").await.unwrap());

        let hour = Duration::from_secs(60 * 60);
        assert!(store.deleted(now - hour).await.unwrap().is_empty());
        assert_eq!(store.deleted(later).await.unwrap(), [hex(&ann)]);
    }

    #[tokio::test]
    async fn accounts_are_listed_and_blocked() {
        let (store, ann, bob) = store().await;
        store.block(&bob, true).await.unwrap();
        let accounts = store.accounts().await.unwrap();
        let accounts: Vec<_> = accounts.iter().map(|it| (it.id, it.blocked)).collect();
        assert_eq!(accounts, [(ann, false), (bob, true)]);
    }
}
