//! Reads the database in which this service used to keep its accounts. Leaves out
//! recovery codes, which last a day at most.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, Row};

use crate::store::{Device, Record, StoredPasskey};

type Id = [u8; 32];

pub fn read(path: &Path) -> Result<Vec<(Id, Record)>> {
    // Not only for reading, as the last changes may be in a file beside it.
    let old = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let mut accounts = rows(&old, "SELECT id, name, blocked FROM accounts", [], |row| {
        let record = Record {
            name: row.get(1)?,
            blocked: row.get(2)?,
            ..Default::default()
        };
        Ok((row.get(0)?, record))
    })?;
    for (id, record) in &mut accounts {
        let query = "SELECT passkey, added FROM passkeys WHERE account = ?1 ORDER BY added, rowid";
        let passkeys = rows(&old, query, [*id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        for (passkey, added) in passkeys {
            let passkey: String = passkey;
            let passkey = serde_json::from_str(&passkey)?;
            record.passkeys.push(StoredPasskey { passkey, added });
        }
        let query = "SELECT key, name, added FROM devices WHERE account = ?1 ORDER BY added, rowid";
        record.devices = rows(&old, query, [*id], |row| {
            Ok(Device {
                key: row.get(0)?,
                name: row.get(1)?,
                added: row.get(2)?,
                prekeys: Vec::new(),
            })
        })?;
    }
    Ok(accounts)
}

fn rows<T>(
    old: &Connection,
    query: &str,
    values: impl rusqlite::Params,
    read: impl FnMut(&Row) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut query = old.prepare(query)?;
    let rows = query.query_map(values, read)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
