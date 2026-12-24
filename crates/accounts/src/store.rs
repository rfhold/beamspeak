use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use webauthn_rs::prelude::{Passkey, Uuid};

/// The ones linked first make room for more.
const MAX_DEVICES: i64 = 50;

const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA foreign_keys = ON;
    CREATE TABLE IF NOT EXISTS accounts (
        id BLOB PRIMARY KEY,
        name TEXT NOT NULL,
        blocked INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE IF NOT EXISTS passkeys (
        id BLOB PRIMARY KEY,
        account BLOB NOT NULL REFERENCES accounts,
        passkey TEXT NOT NULL,
        added INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS passkeys_by_account ON passkeys (account);
    CREATE TABLE IF NOT EXISTS devices (
        key BLOB PRIMARY KEY,
        account BLOB NOT NULL REFERENCES accounts,
        name TEXT NOT NULL,
        added INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS devices_by_account ON devices (account);
    CREATE TABLE IF NOT EXISTS recoveries (
        code TEXT PRIMARY KEY,
        account BLOB NOT NULL REFERENCES accounts,
        expires INTEGER NOT NULL
    ) STRICT;";

/// Keeps everything in one SQLite file. Several programs may use it at once.
pub struct Store(Mutex<Connection>);

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub id: [u8; 32],
    pub name: String,
    pub blocked: bool,
}

pub struct StoredPasskey {
    pub passkey: Passkey,
    pub added: i64,
}

pub struct Device {
    pub key: [u8; 32],
    pub name: String,
    pub added: i64,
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

fn seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn read_account(row: &Row) -> rusqlite::Result<Account> {
    Ok(Account {
        id: row.get(0)?,
        name: row.get(1)?,
        blocked: row.get(2)?,
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self(Mutex::new(connection)))
    }

    fn find(&self, condition: &str, value: impl rusqlite::ToSql) -> Result<Option<Account>> {
        let query = format!("SELECT id, name, blocked FROM accounts WHERE {condition}");
        let connection = self.0.lock().unwrap();
        let found = connection.query_row(&query, [value], read_account);
        Ok(found.optional()?)
    }

    pub fn account(&self, id: &[u8; 32]) -> Result<Option<Account>> {
        self.find("id = ?1", id)
    }

    /// Everyone, by name.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let connection = self.0.lock().unwrap();
        let query = "SELECT id, name, blocked FROM accounts ORDER BY name, id";
        let mut query = connection.prepare(query)?;
        let accounts = query.query_map([], read_account)?;
        Ok(accounts.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_account(&self, id: &[u8; 32], name: &str, passkey: &Passkey) -> Result<()> {
        let mut connection = self.0.lock().unwrap();
        let both = connection.transaction()?;
        both.execute(
            "INSERT INTO accounts (id, name) VALUES (?1, ?2)",
            params![id, name],
        )?;
        insert_passkey(&both, id, passkey)?;
        Ok(both.commit()?)
    }

    pub fn block(&self, id: &[u8; 32], blocked: bool) -> Result<()> {
        let connection = self.0.lock().unwrap();
        connection.execute(
            "UPDATE accounts SET blocked = ?2 WHERE id = ?1",
            params![id, blocked],
        )?;
        Ok(())
    }

    pub fn passkeys(&self, account: &[u8; 32]) -> Result<Vec<StoredPasskey>> {
        let connection = self.0.lock().unwrap();
        let query = "SELECT passkey, added FROM passkeys WHERE account = ?1 ORDER BY added";
        let mut query = connection.prepare(query)?;
        let rows = query.query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.map(|row| {
            let (passkey, added): (String, i64) = row?;
            let passkey = serde_json::from_str(&passkey)?;
            Ok(StoredPasskey { passkey, added })
        })
        .collect()
    }

    /// A passkey and its account.
    pub fn passkey(&self, id: &[u8]) -> Result<Option<([u8; 32], Passkey)>> {
        let connection = self.0.lock().unwrap();
        let query = "SELECT account, passkey FROM passkeys WHERE id = ?1";
        let read = |row: &Row| Ok((row.get(0)?, row.get::<_, String>(1)?));
        let found = connection.query_row(query, [id], read).optional()?;
        let parse = |(account, passkey): ([u8; 32], String)| {
            anyhow::Ok((account, serde_json::from_str(&passkey)?))
        };
        found.map(parse).transpose()
    }

    pub fn add_passkey(&self, account: &[u8; 32], passkey: &Passkey) -> Result<()> {
        insert_passkey(&self.0.lock().unwrap(), account, passkey)
    }

    pub fn update_passkey(&self, passkey: &Passkey) -> Result<()> {
        let text = serde_json::to_string(passkey)?;
        let id: &[u8] = passkey.cred_id().as_ref();
        let connection = self.0.lock().unwrap();
        connection.execute(
            "UPDATE passkeys SET passkey = ?2 WHERE id = ?1",
            params![id, text],
        )?;
        Ok(())
    }

    /// Fails to remove the last one, and those of others.
    pub fn remove_passkey(&self, account: &[u8; 32], id: &[u8]) -> Result<bool> {
        let connection = self.0.lock().unwrap();
        let removed = connection.execute(
            "DELETE FROM passkeys WHERE account = ?1 AND id = ?2
             AND (SELECT count(*) FROM passkeys WHERE account = ?1) > 1",
            params![account, id],
        )?;
        Ok(removed == 1)
    }

    pub fn devices(&self, account: &[u8; 32]) -> Result<Vec<Device>> {
        let connection = self.0.lock().unwrap();
        let query = "SELECT key, name, added FROM devices WHERE account = ?1 ORDER BY added";
        let mut query = connection.prepare(query)?;
        let devices = query.query_map([account], |row| {
            Ok(Device {
                key: row.get(0)?,
                name: row.get(1)?,
                added: row.get(2)?,
            })
        })?;
        Ok(devices.collect::<rusqlite::Result<_>>()?)
    }

    /// The account that a device is linked to.
    pub fn device_account(&self, key: &[u8; 32]) -> Result<Option<Account>> {
        self.find("id = (SELECT account FROM devices WHERE key = ?1)", key)
    }

    /// Links a device, taking it from any other account.
    pub fn link_device(&self, account: &[u8; 32], key: &[u8; 32], name: &str) -> Result<()> {
        let now = seconds(SystemTime::now());
        let mut connection = self.0.lock().unwrap();
        let both = connection.transaction()?;
        both.execute(
            "INSERT OR REPLACE INTO devices (key, account, name, added) VALUES (?1, ?2, ?3, ?4)",
            params![key, account, name, now],
        )?;
        both.execute(
            "DELETE FROM devices WHERE account = ?1 AND key NOT IN
             (SELECT key FROM devices WHERE account = ?1 ORDER BY added DESC, rowid DESC LIMIT ?2)",
            params![account, MAX_DEVICES],
        )?;
        Ok(both.commit()?)
    }

    pub fn remove_device(&self, account: &[u8; 32], key: &[u8]) -> Result<()> {
        let connection = self.0.lock().unwrap();
        connection.execute(
            "DELETE FROM devices WHERE account = ?1 AND key = ?2",
            params![account, key],
        )?;
        Ok(())
    }

    /// Makes a code that lets someone add a passkey to this account. Earlier
    /// ones stop working.
    pub fn add_recovery(&self, account: &[u8; 32], expires: SystemTime) -> Result<String> {
        let code = hex(&crate::random()?);
        let connection = self.0.lock().unwrap();
        connection.execute("DELETE FROM recoveries WHERE account = ?1", [account])?;
        connection.execute(
            "INSERT INTO recoveries (code, account, expires) VALUES (?1, ?2, ?3)",
            params![code, account, seconds(expires)],
        )?;
        Ok(code)
    }

    pub fn recovery(&self, code: &str, now: SystemTime) -> Result<Option<Account>> {
        let now = seconds(now);
        let condition =
            format!("id = (SELECT account FROM recoveries WHERE code = ?1 AND expires > {now})");
        self.find(&condition, code)
    }

    pub fn spend_recovery(&self, code: &str) -> Result<bool> {
        let connection = self.0.lock().unwrap();
        Ok(connection.execute("DELETE FROM recoveries WHERE code = ?1", [code])? == 1)
    }
}

fn insert_passkey(connection: &Connection, account: &[u8; 32], passkey: &Passkey) -> Result<()> {
    let id: &[u8] = passkey.cred_id().as_ref();
    let text = serde_json::to_string(passkey)?;
    connection.execute(
        "INSERT INTO passkeys (id, account, passkey, added) VALUES (?1, ?2, ?3, ?4)",
        params![id, account, text, seconds(SystemTime::now())],
    )?;
    Ok(())
}
