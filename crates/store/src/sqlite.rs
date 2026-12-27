use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, ffi, params,
};
use zeroize::Zeroizing;

use crate::lease::LEASE;
use crate::{ABSENT, Entry};

fn key_file(path: &Path) -> Result<Zeroizing<[u8; 67]>> {
    let file = File::open(path).context("cannot open SQLite key file")?;
    ensure!(file.metadata()?.is_file(), "expected a SQLite key file");
    let mut bytes = Zeroizing::new(Vec::with_capacity(67));
    file.take(67).read_to_end(&mut bytes)?;
    let hex = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let hex = hex.strip_suffix(b"\r").unwrap_or(hex);
    ensure!(
        hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit),
        "expected 64 hex digits in SQLite key file"
    );
    let mut raw = Zeroizing::new([0; 67]);
    raw[..2].copy_from_slice(b"x'");
    raw[2..66].copy_from_slice(hex);
    raw[66] = b'\'';
    Ok(raw)
}

pub(super) fn separate_keys(live: &Path, backup: &Path) -> Result<()> {
    ensure!(
        !key_file(live)?.eq_ignore_ascii_case(&key_file(backup)?[..]),
        "use separate keys for stores and backups"
    );
    Ok(())
}

fn connect(path: &Path, key: Option<&[u8; 67]>) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let connection = Connection::open_with_flags(path, flags)?;
    if let Some(raw) = key {
        // SAFETY: the connection is private and the buffer lives through this call.
        // Keep the key out of SQL text, traces and error messages.
        let result =
            unsafe { ffi::sqlite3_key(connection.handle(), raw.as_ptr().cast(), raw.len() as i32) };
        ensure!(result == ffi::SQLITE_OK, "SQLCipher key setup failed");
        let version: String = connection
            .query_row("PRAGMA cipher_version", [], |row| row.get(0))
            .context("SQLCipher unavailable")?;
        ensure!(!version.is_empty(), "SQLCipher unavailable");
        connection.execute_batch("PRAGMA temp_store = MEMORY")?;
    }
    connection.busy_timeout(Duration::from_secs(5))?;
    connection
        .execute_batch("SELECT count(*) FROM sqlite_schema")
        .context("cannot read SQLite database; check the encryption key and file format")?;
    connection.execute_batch(SCHEMA)?;
    Ok(connection)
}

/// Import an offline SQLite store without opening it for writes.
pub fn import_plaintext(from: &Path, to: &Path) -> Result<usize> {
    let key = std::env::var_os("BEAMSPEAK_STORE_KEY").context("BEAMSPEAK_STORE_KEY required")?;
    import(from, to, Path::new(&key))
}

pub(crate) fn import(from: &Path, to: &Path, key: &Path) -> Result<usize> {
    let key = key_file(key)?;
    ensure!(to != Path::new(":memory:"), "expected a new SQLite file");
    let source = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.execute_batch("BEGIN")?;
    let last: i64 = source.query_row("SELECT max(last) FROM revisions", [], |r| r.get(0))?;
    let mut read = source.prepare(
        "SELECT key, value, revision, expires FROM entries WHERE key != ?1
         AND (expires IS NULL OR expires > ?2)",
    )?;
    let mut rows = read.query(params![LEASE, now()])?;
    let mut row = rows.next()?.context("there is nothing to import")?;
    File::create_new(to).context("import requires a new destination")?;
    let mut target = connect(to, Some(&key))?;
    let change = target.transaction()?;
    change.execute("INSERT INTO revisions(last) VALUES (?1)", [last])?;
    let mut count = 0;
    {
        let mut insert = change.prepare("INSERT INTO entries VALUES (?1, ?2, ?3, ?4)")?;
        loop {
            insert.execute(params![
                row.get_ref(0)?,
                row.get_ref(1)?,
                row.get_ref(2)?,
                row.get_ref(3)?
            ])?;
            count += 1;
            let Some(next) = rows.next()? else { break };
            row = next;
        }
    }
    change.commit()?;
    Ok(count)
}

// Overwrites what was deleted, as people expect of messages that expire.
const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = FULL;
    PRAGMA secure_delete = ON;
    CREATE TABLE IF NOT EXISTS revisions (
        last INTEGER PRIMARY KEY AUTOINCREMENT
    ) STRICT;
    CREATE TABLE IF NOT EXISTS entries (
        key TEXT PRIMARY KEY,
        value BLOB NOT NULL,
        revision INTEGER NOT NULL,
        expires INTEGER
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS entries_by_expiry ON entries (expires);";

#[derive(Clone)]
pub struct Sqlite(Arc<Mutex<Connection>>);

impl Sqlite {
    pub fn open(path: &Path, key: Option<&Path>) -> Result<Self> {
        let key = key.map(key_file).transpose()?;
        let connection = connect(path, key.as_deref())?;
        Ok(Self(Arc::new(Mutex::new(connection))))
    }

    pub fn get(&self, key: &str) -> Result<Option<Entry>> {
        let connection = self.0.lock().unwrap();
        let now = now();
        let query = "SELECT value, revision, expires FROM entries
                     WHERE key = ?1 AND (expires IS NULL OR expires > ?2)";
        let read = |row: &rusqlite::Row| {
            Ok(Entry {
                value: row.get(0)?,
                revision: row.get::<_, i64>(1)? as u64,
                lifetime: row
                    .get::<_, Option<i64>>(2)?
                    .map(|expires| Duration::from_millis((expires - now) as u64)),
            })
        };
        let found = connection.query_row(query, params![key, now], read);
        Ok(found.optional()?)
    }

    pub fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let connection = self.0.lock().unwrap();
        // "/" comes right after "." in ASCII.
        let mut query = connection.prepare_cached(
            "SELECT key FROM entries
             WHERE (?1 = '' OR key > ?1 || '.' AND key < ?1 || '/')
             AND (expires IS NULL OR expires > ?2) ORDER BY key",
        )?;
        let keys = query.query_map(params![prefix, now()], |row| row.get(0))?;
        Ok(keys.collect::<rusqlite::Result<_>>()?)
    }

    pub fn put(
        &self,
        key: &str,
        value: &[u8],
        revision: u64,
        lifetime: Option<Duration>,
    ) -> Result<Option<u64>> {
        let mut connection = self.0.lock().unwrap();
        let change = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = put(&change, key, value, revision, lifetime)?;
        change.commit()?;
        Ok(revision)
    }

    /// All or nothing.
    pub fn add(&self, entries: &[(String, Entry)]) -> Result<()> {
        let mut connection = self.0.lock().unwrap();
        let change = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (key, entry) in entries {
            let added = put(&change, key, &entry.value, ABSENT, entry.lifetime)?;
            ensure!(added.is_some(), "{key} is already there");
        }
        Ok(change.commit()?)
    }

    pub fn delete(&self, key: &str, revision: u64) -> Result<bool> {
        let connection = self.0.lock().unwrap();
        let deleted = connection.execute(
            "DELETE FROM entries WHERE key = ?1 AND revision = ?2
             AND (expires IS NULL OR expires > ?3)",
            params![key, revision as i64, now()],
        )?;
        Ok(deleted == 1)
    }
}

fn put(
    change: &Transaction,
    key: &str,
    value: &[u8],
    revision: u64,
    lifetime: Option<Duration>,
) -> Result<Option<u64>> {
    let now = now();
    change.execute("DELETE FROM entries WHERE expires <= ?1", [now])?;
    let query = "SELECT revision FROM entries WHERE key = ?1";
    let current = change.query_row(query, [key], |row| row.get::<_, i64>(0));
    if current.optional()?.unwrap_or(ABSENT as i64) != revision as i64 {
        return Ok(None);
    }
    change.execute("INSERT INTO revisions DEFAULT VALUES", [])?;
    let revision = change.last_insert_rowid();
    change.execute("DELETE FROM revisions WHERE last < ?1", [revision])?;
    let expires = lifetime.map(|it| now + it.as_millis() as i64);
    change.execute(
        "INSERT OR REPLACE INTO entries (key, value, revision, expires)
         VALUES (?1, ?2, ?3, ?4)",
        params![key, value, revision, expires],
    )?;
    Ok(Some(revision as u64))
}

fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_millis() as i64
}
