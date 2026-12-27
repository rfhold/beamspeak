//! Named values that last: in a SQLite file for one machine, or in NATS
//! JetStream, where they survive the loss of a machine.
//!
//! Every change says which revision it replaces, so nobody overwrites what
//! they have not seen.

mod copy;
#[cfg(test)]
mod encryption;
mod lease;
mod nats;
mod sqlite;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};

pub use copy::{PREKEY_GENERATION, copy};
pub use lease::{Lease, Turn};
pub use sqlite::import_plaintext;

/// The revision of what does not exist.
pub const ABSENT: u64 = 0;

/// How often to try a change that others get ahead of.
pub const ATTEMPTS: usize = 10;

/// How much to ask of NATS at once.
const PARALLEL: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub value: Vec<u8>,
    pub revision: u64,
    /// How long it still lasts, if it does not last for good.
    pub lifetime: Option<Duration>,
}

#[derive(Clone)]
pub struct Store(Backend);

#[derive(Clone)]
enum Backend {
    Sqlite(sqlite::Sqlite),
    Nats(Arc<nats::Nats>),
}

impl Store {
    /// Check before opening (and possibly creating) a file for a public service.
    pub fn require_encryption(place: &str) -> Result<()> {
        ensure!(
            !place.starts_with("nats://") && !place.starts_with("tls://"),
            "public services require encrypted SQLite storage"
        );
        ensure!(
            place == ":memory:" || std::env::var_os("BEAMSPEAK_STORE_KEY").is_some(),
            "set BEAMSPEAK_STORE_KEY to the path of a file containing 64 random hex digits"
        );
        Ok(())
    }

    /// The path of a SQLite file, or a bucket on NATS, as
    /// `nats://HOST:PORT,HOST:PORT/BUCKET`. Either is created if missing, with
    /// three copies if there are as many hosts. For NATS, the environment may
    /// have `NATS_USER` and `NATS_PASSWORD`.
    pub async fn open(place: &str) -> Result<Self> {
        if !place.starts_with("nats://") && !place.starts_with("tls://") {
            return Self::file(place.as_ref()).with_context(|| place.to_string());
        }
        let parts = place.rsplit_once('/').filter(|(hosts, bucket)| {
            // Not the slashes in front of the first host.
            !hosts.ends_with('/') && !bucket.is_empty()
        });
        let (hosts, bucket) = parts.context("expected nats://HOST:PORT/BUCKET")?;
        let copies = if hosts.split(',').count() < 3 { 1 } else { 3 };
        Self::nats(hosts, bucket, copies).await
    }

    /// Forgets everything at the end.
    pub fn memory() -> Result<Self> {
        Self::file(":memory:".as_ref())
    }

    /// A SQLite file, encrypted when BEAMSPEAK_STORE_KEY names a key file.
    pub fn file(path: &Path) -> Result<Self> {
        Self::sqlite(path, std::env::var_os("BEAMSPEAK_STORE_KEY"))
    }

    /// An encrypted store always needs an independent backup key.
    pub fn backup(path: &Path) -> Result<Self> {
        let key = std::env::var_os("BEAMSPEAK_BACKUP_KEY");
        if let Some(live) = std::env::var_os("BEAMSPEAK_STORE_KEY") {
            let backup = key.as_deref().context("BEAMSPEAK_BACKUP_KEY required")?;
            sqlite::separate_keys(Path::new(&live), Path::new(backup))?;
        }
        Self::sqlite(path, key)
    }

    fn sqlite(path: &Path, key: Option<std::ffi::OsString>) -> Result<Self> {
        Ok(Self(Backend::Sqlite(sqlite::Sqlite::open(
            path,
            key.as_deref().map(Path::new),
        )?)))
    }

    /// A bucket on NATS, created if missing with this many copies. `servers`
    /// are URLs separated by commas.
    pub async fn nats(servers: &str, bucket: &str, copies: usize) -> Result<Self> {
        let nats = nats::Nats::open(servers, bucket, copies).await?;
        Ok(Self(Backend::Nats(Arc::new(nats))))
    }

    pub async fn get(&self, key: &str) -> Result<Option<Entry>> {
        check(key)?;
        match &self.0 {
            Backend::Sqlite(it) => it.get(key),
            Backend::Nats(it) => it.get(key).await,
        }
    }

    /// The keys below `prefix`, such as `a.b` and `a.c.d` for `a`, in order.
    /// Without a prefix, all of them.
    /// Some may have just been deleted.
    pub async fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        if !prefix.is_empty() {
            check(prefix)?;
        }
        match &self.0 {
            Backend::Sqlite(it) => it.keys(prefix),
            Backend::Nats(it) => it.keys(prefix).await,
        }
    }

    /// Replaces `revision`, which may be [`ABSENT`], and returns the new one.
    /// `None` if someone else changed it. The value disappears after
    /// `lifetime`, in whole seconds, if there is one.
    pub async fn put(
        &self,
        key: &str,
        value: &[u8],
        revision: u64,
        lifetime: Option<Duration>,
    ) -> Result<Option<u64>> {
        check(key)?;
        let lifetime = lifetime.map(|it| Duration::from_secs(it.as_secs().max(1)));
        match &self.0 {
            Backend::Sqlite(it) => it.put(key, value, revision, lifetime),
            Backend::Nats(it) => it.put(key, value, revision, lifetime).await,
        }
    }

    /// Inserts absent values. Atomic on SQLite; NATS can partially succeed.
    pub async fn add(&self, entries: &[(String, Entry)]) -> Result<()> {
        for (key, _) in entries {
            check(key)?;
        }
        match &self.0 {
            Backend::Sqlite(it) => it.add(entries),
            Backend::Nats(_) => {
                let work = stream::iter(entries).map(Ok);
                work.try_for_each_concurrent(PARALLEL, async |(key, entry)| {
                    let put = self.put(key, &entry.value, ABSENT, entry.lifetime);
                    ensure!(put.await?.is_some(), "{key} is already there");
                    Ok(())
                })
                .await
            }
        }
    }

    /// Replaces whatever is there.
    pub async fn set(&self, key: &str, value: &[u8]) -> Result<()> {
        for _ in 0..ATTEMPTS {
            let revision = self.get(key).await?.map_or(ABSENT, |it| it.revision);
            if self.put(key, value, revision, None).await?.is_some() {
                return Ok(());
            }
        }
        bail!("{key} keeps changing")
    }

    /// Returns whether it was still at `revision`.
    pub async fn delete(&self, key: &str, revision: u64) -> Result<bool> {
        check(key)?;
        match &self.0 {
            Backend::Sqlite(it) => it.delete(key, revision),
            Backend::Nats(it) => it.delete(key, revision).await,
        }
    }

    /// Whether other processes may want to do the same work.
    pub fn is_shared(&self) -> bool {
        matches!(self.0, Backend::Nats(_))
    }
}

/// Words of plain characters with dots in between, as both kinds allow.
fn check(key: &str) -> Result<()> {
    let plain = |c: u8| c.is_ascii_alphanumeric() || b"-_=".contains(&c);
    let good = |word: &str| !word.is_empty() && word.bytes().all(plain);
    ensure!(key.split('.').all(good), "{key:?} is not a usable key");
    Ok(())
}
