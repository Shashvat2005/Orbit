use crate::{
    Access, AttachmentState as State, DeviceId, Error, Result, ShareId, SharedRoot,
    VolumeAttachment, VolumeId, db, fs,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use rustix::fs::{AtFlags, Dir, FileType, statat};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_SLOTS: usize = 128;
const MARKER_LIMIT: u64 = 4096;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    version: u32,
    id: VolumeId,
    registered_unix_seconds: u64,
}

fn valid(slot: &str) -> Result<()> {
    if !(1..=48).contains(&slot.len())
        || !slot
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::InvalidSlot);
    }
    Ok(())
}

fn marker(volume: &File) -> Result<VolumeId> {
    let dir = fs::child(volume, ".orbit")?;
    let file = fs::regular(&dir, OsStr::new("volume.json"))?;
    let mut data = Vec::new();
    file.take(MARKER_LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MARKER_LIMIT {
        return Err(Error::Corrupt);
    }
    let m: Marker = serde_json::from_slice(&data).map_err(|_| Error::Corrupt)?;
    if m.version != 1
        || m.id.0.get_version_num() != 4
        || m.id.0.get_variant() != uuid::Variant::RFC4122
    {
        return Err(Error::Corrupt);
    }
    Ok(m.id)
}

fn initialize(vol: &File, sample: bool) -> Result<()> {
    let files = fs::create_dir(vol, "files")?;
    if sample {
        let mut example = fs::create(&files, OsStr::new("hello.txt"))?;
        example.write_all(b"Orbit sandbox\n")?;
        example.sync_all()?;
    }
    files.sync_all()?;
    let meta = fs::create_dir(vol, ".orbit")?;
    let value = Marker {
        version: 1,
        id: VolumeId::generate(),
        registered_unix_seconds: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Unavailable)?
            .as_secs(),
    };
    let mut output = fs::create(&meta, OsStr::new("volume.json"))?;
    output.write_all(&serde_json::to_vec(&value).map_err(|_| Error::Corrupt)?)?;
    output.sync_all()?;
    meta.sync_all()?;
    vol.sync_all()?;
    Ok(())
}

struct Slot {
    name: String,
    binding: Option<String>,
    marker: Result<VolumeId>,
}

fn scan(slots: &File) -> Result<Vec<Slot>> {
    let mut found = Vec::new();
    for entry in Dir::read_from(slots)? {
        let entry = entry?;
        let raw = entry.file_name().to_bytes();
        if matches!(raw, b"." | b"..") {
            continue;
        }
        if found.len() == MAX_SLOTS {
            return Err(Error::Limit);
        }
        let name = std::str::from_utf8(raw).map_err(|_| Error::InvalidSlot)?;
        valid(name)?;
        let (binding, marker) = match fs::child(slots, name) {
            Ok(dir) => (Some(fs::binding(&dir)?), marker(&dir)),
            Err(e) => (None, Err(e)),
        };
        found.push(Slot {
            name: name.to_owned(),
            binding,
            marker,
        });
    }
    Ok(found)
}

fn resolve(volume: db::Volume, slots: &[Slot]) -> VolumeAttachment {
    let duplicate = slots
        .iter()
        .filter(|s| matches!(s.marker,Ok(id) if id==volume.id))
        .count()
        > 1;
    let matched = slots
        .iter()
        .find(|s| s.binding.as_ref() == Some(&volume.binding));
    let state = if duplicate {
        State::Duplicate
    } else {
        match matched.map(|s| &s.marker) {
            Some(Ok(id)) if *id == volume.id => State::Mounted,
            Some(Ok(_)) => State::Unrecognized,
            Some(Err(Error::Corrupt | Error::Missing)) => State::Corrupt,
            Some(Err(_)) => State::Inaccessible,
            None if slots
                .iter()
                .any(|s| matches!(s.marker,Ok(id) if id==volume.id)) =>
            {
                State::Unrecognized
            }
            None => State::Disconnected,
        }
    };
    VolumeAttachment {
        id: volume.id,
        name: volume.name,
        slot: matched.map(|s| s.name.clone()),
        state,
    }
}

fn private_dir(parent: &File, name: &str) -> Result<File> {
    let dir = match fs::create_dir(parent, name) {
        Err(Error::Conflict) => fs::child(parent, name)?,
        other => other?,
    };
    let meta = dir.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(Error::Denied);
    }
    Ok(dir)
}

/// A single local catalog. The only accessible data roots are generated sandbox slots.
pub struct Engine {
    pub(crate) conn: Connection,
    pub(crate) state: File,

    pub(crate) test_store: bool,
    database: std::path::PathBuf,
    slots: File,
    pub(crate) staging: File,
}

impl Engine {
    /// The trusted host supplies its home directory, or a private temporary home in tests.
    pub fn open(home: &Path) -> Result<Self> {
        Self::open_profile(home, None, false)
    }

    pub fn open_profile(home: &Path, profile: Option<&str>, test_store: bool) -> Result<Self> {
        let home = home.canonicalize()?;
        if test_store {
            let temp = std::env::temp_dir().canonicalize()?;
            if profile.is_none()
                || home == temp
                || !home.starts_with(&temp)
                || home.metadata()?.mode() & 0o022 != 0
            {
                return Err(Error::Credential);
            }
        }
        let base = File::open(&home)?;
        #[cfg(target_os = "macos")]
        if base.metadata()?.dev() != std::fs::metadata("/private/var")?.dev() {
            return Err(Error::Denied);
        }
        let mut state = private_dir(&base, ".orbit-dev")?;
        let mut path = home.join(".orbit-dev");
        if let Some(name) = profile {
            valid(name)?;
            state = private_dir(&private_dir(&state, "profiles")?, name)?;
            path = path.join("profiles").join(name);
        }
        let slots = private_dir(&state, "slots")?;
        let database = path.join("catalog.sqlite3");
        for name in [
            "catalog.sqlite3",
            "catalog.sqlite3-journal",
            "catalog.sqlite3-wal",
            "catalog.sqlite3-shm",
        ] {
            // Opening and closing SQLite files independently can release process-wide locks.
            match statat(&state, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s)
                    if FileType::from_raw_mode(s.st_mode) == FileType::RegularFile
                        && s.st_nlink == 1 => {}
                Ok(_) => return Err(Error::Denied),
                Err(rustix::io::Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
        }
        let conn = db::open(&database)?;
        Ok(Self {
            conn,
            slots,
            staging: private_dir(&state, "staging")?,
            state,
            test_store,
            database,
        })
    }

    pub(crate) fn worker(&self) -> Result<Self> {
        Ok(Self {
            conn: db::open(&self.database)?,
            state: self.state.try_clone()?,
            database: self.database.clone(),
            test_store: self.test_store,
            slots: self.slots.try_clone()?,
            staging: self.staging.try_clone()?,
        })
    }

    // Hold only across bounded mutations or final publication. Never hold during streaming.
    pub(crate) fn writer(&self) -> Result<Transaction<'_>> {
        let _scope = crate::jobs::profile::span("writer_lock");
        Ok(Transaction::new_unchecked(
            &self.conn,
            TransactionBehavior::Immediate,
        )?)
    }

    pub fn check_catalog(&self) -> Result<()> {
        let result: String = self
            .conn
            .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if result != "ok" || self.conn.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(Error::Schema);
        }
        for grant in self.shares()? {
            self.root(grant.id, false)?;
        }
        Ok(())
    }

    pub fn device_id(&self) -> Result<DeviceId> {
        db::device(&self.conn)
    }
    pub fn schema_version(&self) -> i64 {
        db::SCHEMA
    }

    pub fn volumes(&self) -> Result<Vec<VolumeAttachment>> {
        let slots = scan(&self.slots)?;
        Ok(db::volumes(&self.conn)?
            .into_iter()
            .map(|v| resolve(v, &slots))
            .collect())
    }

    /// New slots are created exclusively. Existing slots must have an intact marker.
    /// Repeating registration cannot upgrade permissions or repair a broken marker.
    pub fn register(&mut self, slot: &str, sample: bool) -> Result<VolumeAttachment> {
        valid(slot)?;
        let tx = self.writer()?;
        let before = scan(&self.slots)?;
        let volume = if before.iter().any(|s| s.name == slot) {
            if sample {
                return Err(Error::Conflict);
            }
            fs::child(&self.slots, slot)?
        } else {
            if before.len() >= MAX_SLOTS || db::volumes(&self.conn)?.len() >= MAX_SLOTS {
                return Err(Error::Limit);
            }
            let dir = fs::create_dir(&self.slots, slot)?;
            initialize(&dir, sample)?;
            self.slots.sync_all()?;
            dir
        };
        let id = marker(&volume).map_err(|e| {
            if matches!(e, Error::Missing) {
                Error::Corrupt
            } else {
                e
            }
        })?;
        fs::child(&volume, "files")?;
        let local = fs::binding(&volume)?;
        let slots = scan(&self.slots)?;
        if slots
            .iter()
            .any(|s| s.name != slot && matches!(s.marker,Ok(other) if other==id))
        {
            return Err(Error::Duplicate);
        }
        db::register(&tx, id, slot, &local)?;
        let result = self
            .volumes()?
            .into_iter()
            .find(|v| v.id == id)
            .ok_or(Error::Unavailable)?;
        if result.state != State::Mounted || result.slot.as_deref() != Some(slot) {
            return Err(Error::Unavailable);
        }
        tx.commit()?;
        Ok(result)
    }

    /// Forget only local authorization. SQLite cascades the matching share revocation.
    pub fn unregister(&mut self, id: VolumeId) -> Result<()> {
        if self
            .conn
            .execute("DELETE FROM volumes WHERE id=?", [id.to_string()])?
            == 0
        {
            return Err(Error::Missing);
        }
        Ok(())
    }

    fn files(&self, id: VolumeId) -> Result<File> {
        let volume = db::volumes(&self.conn)?
            .into_iter()
            .find(|v| v.id == id)
            .ok_or(Error::Missing)?;
        let local = volume.binding.clone();
        let attached = resolve(volume, &scan(&self.slots)?);
        match attached.state {
            State::Mounted => (),
            State::Duplicate => return Err(Error::Duplicate),
            State::Corrupt => return Err(Error::Corrupt),
            _ => return Err(Error::Unavailable),
        }
        let slot = attached.slot.ok_or(Error::Unavailable)?;
        let dir = fs::child(&self.slots, slot)?;
        if fs::binding(&dir)? != local || marker(&dir)? != id {
            return Err(Error::Unavailable);
        }
        fs::child(&dir, "files").map_err(|e| match e {
            Error::Missing => Error::Unavailable,
            error => error,
        })
    }

    pub fn shares(&self) -> Result<Vec<SharedRoot>> {
        db::shares(&self.conn)
    }

    pub fn grant(&mut self, id: VolumeId, access: Access) -> Result<SharedRoot> {
        let tx = self.writer()?;
        let files = self.files(id)?;
        let grant = db::grant(&tx, id, access, &fs::binding(&files)?)?;
        tx.commit()?;
        Ok(grant)
    }

    pub fn revoke(&mut self, id: ShareId) -> Result<()> {
        if self
            .conn
            .execute("DELETE FROM shares WHERE id=?", [id.to_string()])?
            == 0
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub(crate) fn root(&self, share: ShareId, write: bool) -> Result<File> {
        let (volume, local) = db::authorize(&self.conn, share, write)?;
        let files = self.files(volume)?;
        if fs::binding(&files)? != local {
            return Err(Error::Denied);
        }
        Ok(files)
    }
}
