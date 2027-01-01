use crate::{Access, DeviceId, Error, Result, ShareId, SharedRoot, VolumeId};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{path::Path, time::Duration};

pub(crate) const SCHEMA: i64 = 8;
const APP_ID: i64 = 1330790996;

pub(crate) fn open(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(3))?;
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
                        PRAGMA trusted_schema=OFF;
                        PRAGMA synchronous=FULL;
                        PRAGMA fullfsync=ON;
                        PRAGMA checkpoint_fullfsync=ON;",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let app: i64 = tx.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    match (app, version) {
        (0, 0) => {
            let objects: i64 =
                tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            if objects != 0 {
                return Err(Error::Schema);
            }
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.execute(
                "INSERT INTO device(singleton,id) VALUES(1,?)",
                [DeviceId::generate().to_string()],
            )?;
        }
        (APP_ID, 1..=SCHEMA) => (),
        _ => return Err(Error::Schema),
    }
    if version < 2 {
        tx.execute_batch(include_str!("network.sql"))?;
    }
    if version < 3 {
        tx.execute_batch(include_str!("jobs/schema.sql"))?;
    }
    if version < 4 {
        tx.execute_batch(include_str!("jobs/catalog.sql"))?;
    }
    if version < 5 {
        tx.execute_batch(include_str!("jobs/history.sql"))?;
    }
    if version < 6 {
        tx.execute_batch(include_str!("jobs/locations.sql"))?;
    }
    if version < 7 {
        tx.execute_batch(include_str!("jobs/checks.sql"))?;
    }
    if version < 8 {
        tx.execute_batch(include_str!("jobs/query_plan.sql"))?;
    }
    tx.commit()?;
    Ok(conn)
}

pub(crate) fn device(conn: &Connection) -> Result<DeviceId> {
    let id: String = conn.query_row("SELECT id FROM device WHERE singleton=1", [], |r| r.get(0))?;
    id.parse()
}

pub(crate) struct Volume {
    pub id: VolumeId,
    pub name: String,
    pub binding: String,
}

pub(crate) fn volumes(conn: &Connection) -> Result<Vec<Volume>> {
    let mut stmt = conn.prepare("SELECT id,name,binding FROM volumes ORDER BY name,id LIMIT ?")?;
    let mut result = Vec::new();
    let mut rows = stmt.query([crate::registry::MAX_SLOTS as i64 + 1])?;
    while let Some(row) = rows.next()? {
        result.push(Volume {
            id: row.get::<_, String>(0)?.parse()?,
            name: row.get(1)?,
            binding: row.get(2)?,
        });
    }
    if result.len() > crate::registry::MAX_SLOTS {
        return Err(Error::Limit);
    }
    Ok(result)
}

pub(crate) fn register(
    tx: &rusqlite::Transaction<'_>,
    id: VolumeId,
    name: &str,
    local: &str,
) -> Result<()> {
    let existing = volumes(tx)?;
    for volume in &existing {
        if volume.id == id || volume.binding == local {
            return if volume.id == id && volume.binding == local {
                Ok(())
            } else {
                Err(Error::Duplicate)
            };
        }
    }
    if existing.len() >= crate::registry::MAX_SLOTS {
        return Err(Error::Limit);
    }
    tx.execute(
        "INSERT INTO volumes(id,name,binding) VALUES(?,?,?)",
        params![id.to_string(), name, local],
    )?;
    Ok(())
}

pub(crate) fn shares(conn: &Connection) -> Result<Vec<SharedRoot>> {
    let mut stmt = conn.prepare("SELECT id,volume,writable FROM shares ORDER BY id LIMIT ?")?;
    let mut result = Vec::new();
    let mut rows = stmt.query([crate::registry::MAX_SLOTS as i64 + 1])?;
    while let Some(row) = rows.next()? {
        result.push(SharedRoot {
            id: row.get::<_, String>(0)?.parse()?,
            volume: row.get::<_, String>(1)?.parse()?,
            access: if row.get(2)? {
                Access::ReadWrite
            } else {
                Access::ReadOnly
            },
        });
    }
    if result.len() > crate::registry::MAX_SLOTS {
        return Err(Error::Limit);
    }
    Ok(result)
}

pub(crate) fn grant(
    conn: &Connection,
    volume: VolumeId,
    access: Access,
    local: &str,
) -> Result<SharedRoot> {
    let id = ShareId::generate();
    let added = conn.execute(
        "INSERT INTO shares(id,volume,binding,writable) VALUES(?,?,?,?)
                            ON CONFLICT(volume) DO NOTHING",
        params![
            id.to_string(),
            volume.to_string(),
            local,
            access == Access::ReadWrite
        ],
    )?;
    if added == 0 {
        return Err(Error::Conflict);
    }
    Ok(SharedRoot { id, volume, access })
}

pub(crate) fn authorize(conn: &Connection, id: ShareId, write: bool) -> Result<(VolumeId, String)> {
    let (volume, local): (String, String) = conn
        .query_row(
            "SELECT volume,binding FROM shares WHERE id=? AND (writable=1 OR ?=0)",
            params![id.to_string(), write],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Denied)?;
    Ok((volume.parse()?, local))
}
