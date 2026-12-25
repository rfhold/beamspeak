use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{ABSENT, Entry};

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
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self(Arc::new(Mutex::new(connection))))
    }

    pub fn get(&self, key: &str) -> Result<Option<Entry>> {
        let connection = self.0.lock().unwrap();
        let query = "SELECT value, revision FROM entries
                     WHERE key = ?1 AND (expires IS NULL OR expires > ?2)";
        let read = |row: &rusqlite::Row| {
            Ok(Entry {
                value: row.get(0)?,
                revision: row.get::<_, i64>(1)? as u64,
            })
        };
        let found = connection.query_row(query, params![key, now()], read);
        Ok(found.optional()?)
    }

    pub fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let connection = self.0.lock().unwrap();
        // "/" comes right after "." in ASCII.
        let mut query = connection.prepare_cached(
            "SELECT key FROM entries WHERE key > ?1 || '.' AND key < ?1 || '/'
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
        let now = now();
        let change =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        change.commit()?;
        Ok(Some(revision as u64))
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

fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_millis() as i64
}
