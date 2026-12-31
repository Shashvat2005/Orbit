use crate::{
    Engine, Error, Receipt, Remote, Result, ShareId,
    copy::{Snapshot, Staged},
    fs,
    transport::Incoming,
    wire::{self, Request},
};
use rusqlite::{OptionalExtension, params};
use rustix::fs::{AtFlags, fstatvfs, statat};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};

const CHUNK: usize = 64 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_REMOTE_PAGE: usize = 128;

impl Engine {
    // Check the current pairing *and* grant revision. Regranting the same share cannot
    // resurrect an in-flight stream which lost authorization.
    fn revision(&self, fp: &str, epoch: &str, share: ShareId) -> Result<String> {
        self.conn
            .query_row(
                "SELECT g.revision FROM grants g JOIN peers p USING(fingerprint)
            WHERE g.share=? AND p.fingerprint=? AND p.pairing=? AND p.revoked=0",
                params![share.to_string(), fp, epoch],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Denied)
    }

    pub(crate) fn remote_query(&self, fp: &str, epoch: &str, req: Request) -> Result<Value> {
        let share = match &req {
            Request::Shares => {
                let mut stmt=self.conn.prepare("SELECT g.share,g.writable FROM grants g JOIN peers p USING(fingerprint)
                    WHERE p.fingerprint=? AND p.pairing=? AND p.revoked=0 ORDER BY g.share LIMIT 128")?;
                let rows = stmt.query_map(params![fp, epoch], |r| {
                    let id: String = r.get(0)?;
                    let write: bool = r.get(1)?;
                    Ok(json!({"id":id,"access":if write {"read_write"}else{"read_only"}}))
                })?;
                return Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?));
            }
            Request::Browse { share, .. } | Request::Stat { share, .. } => *share,
            _ => return Err(Error::Protocol),
        };
        let grant = self.revision(fp, epoch, share)?;
        let value = match req {
            Request::Browse {
                path,
                offset,
                limit,
                ..
            } => {
                if limit > MAX_REMOTE_PAGE {
                    return Err(Error::Limit);
                }
                serde_json::to_value(self.browse(share, Path::new(&path), offset, limit)?)
            }
            Request::Stat { path, .. } => {
                serde_json::to_value(self.metadata(share, Path::new(&path))?)
            }
            _ => return Err(Error::Protocol),
        }
        .map_err(|_| Error::Protocol)?;
        if self.revision(fp, epoch, share)? != grant {
            return Err(Error::Denied);
        }
        Ok(value)
    }

    fn source_file(&self, share: ShareId, path: &str) -> Result<File> {
        let parts = fs::components(Path::new(path))?;
        let (name, dirs) = parts.split_last().ok_or(Error::InvalidPath)?;
        fs::regular(&fs::descend(self.root(share, false)?, dirs)?, name)
    }

    pub(crate) fn send_file(
        &self,
        tls: &mut Incoming,
        seq: u32,
        fp: &str,
        epoch: &str,
        share: ShareId,
        path: &str,
    ) -> Result<()> {
        let prepare = || {
            let grant = self.revision(fp, epoch, share)?;
            let file = self.source_file(share, path)?;
            let snapshot = Snapshot::of(&file)?;
            if snapshot.len > MAX_FILE {
                return Err(Error::Limit);
            }
            Ok((grant, file, snapshot))
        };
        let (revision, mut file, before) = match prepare() {
            Ok(data) => data,
            Err(e) => return wire::reply(tls, seq, Err(e)),
        };
        wire::reply(&mut *tls, seq, Ok(json!({"bytes":before.len})))?;
        let stream = (|| {
            let mut digest = blake3::Hasher::new();
            let mut buf = vec![0; CHUNK];
            let mut remaining = before.len;
            while remaining > 0 {
                let count = remaining.min(CHUNK as u64) as usize;
                file.read_exact(&mut buf[..count])
                    .map_err(|_| Error::Changed)?;
                if self.revision(fp, epoch, share)? != revision {
                    return Err(Error::Denied);
                }
                wire::frame(&mut *tls, &buf[..count], CHUNK)?;
                digest.update(&buf[..count]);
                remaining -= count as u64;
            }
            if self.revision(fp, epoch, share)? != revision {
                return Err(Error::Denied);
            }
            if before != Snapshot::of(&file)?
                || before != Snapshot::of(&self.source_file(share, path)?)?
            {
                return Err(Error::Changed);
            }
            Ok(json!({"blake3":digest.finalize().to_hex().as_str()}))
        })();
        // An empty binary frame separates the data from the final result or failure.
        wire::frame(&mut *tls, &[], CHUNK)?;
        wire::reply(tls, seq, stream)
    }
}

impl Remote<'_> {
    pub fn shares(&mut self) -> Result<Value> {
        self.call(Request::Shares)
    }
    pub fn browse(
        &mut self,
        share: ShareId,
        path: String,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        self.call(Request::Browse {
            share,
            path,
            offset,
            limit,
        })
    }
    pub fn stat(&mut self, share: ShareId, path: String) -> Result<Value> {
        self.call(Request::Stat { share, path })
    }

    /// A file body is the only in-flight request. Drop the connection after any failure.
    pub fn download(
        &mut self,
        share: ShareId,
        path: String,
        destination: ShareId,
        to: &Path,
        cancel: impl Fn() -> bool,
    ) -> Result<Receipt> {
        let parts = fs::components(to)?;
        let (name, dirs) = parts.split_last().ok_or(Error::InvalidPath)?;
        let engine = self.engine;
        let target = || fs::descend(engine.root(destination, true)?, dirs);
        let parent = target()?;
        match statat(&parent, *name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(Error::Conflict),
            Err(rustix::io::Errno::NOENT) => (),
            Err(e) => return Err(e.into()),
        }
        let header = self.call(Request::Download { share, path })?;
        let size = header["bytes"].as_u64().ok_or(Error::Protocol)?;
        if size > MAX_FILE {
            return Err(Error::Limit);
        }
        let space = fstatvfs(&parent)?;
        if space.f_bavail.saturating_mul(space.f_frsize) < size {
            return Err(Error::Io(std::io::ErrorKind::StorageFull));
        }
        let mut staged = Staged::new(&engine.staging)?;
        let mut remaining = size;
        let mut digest = blake3::Hasher::new();
        loop {
            if cancel() {
                return Err(Error::Cancelled);
            }
            let chunk = wire::read_frame(&mut self.tls, CHUNK)?;
            if chunk.is_empty() {
                break;
            }
            if chunk.len() as u64 > remaining {
                return Err(Error::Protocol);
            }
            if !engine.is_trusted(&self.fp, &self.epoch)? {
                return Err(Error::Denied);
            }
            staged.file.write_all(&chunk)?;
            digest.update(&chunk);
            remaining -= chunk.len() as u64;
        }
        let trailer = wire::response(&mut self.tls, self.seq)?;
        let hash = digest.finalize();
        if remaining != 0 || trailer["blake3"].as_str() != Some(hash.to_hex().as_str()) {
            return Err(Error::Verification);
        }
        staged.file.sync_all()?;
        staged.file.rewind()?;
        let written = Snapshot::of(&staged.file)?;
        let mut verify = blake3::Hasher::new();
        verify.update_reader((&mut staged.file).take(MAX_FILE + 1))?;
        if verify.finalize() != hash
            || written.len != size
            || written != Snapshot::of(&staged.file)?
        {
            return Err(Error::Verification);
        }
        let _publishing = engine.writer()?;
        if !engine.is_trusted(&self.fp, &self.epoch)?
            || fs::binding(&parent)? != fs::binding(&target()?)?
        {
            return Err(Error::Denied);
        }
        if cancel() {
            return Err(Error::Cancelled);
        }
        staged.publish(&parent, name)?;
        Ok(Receipt {
            bytes: size,
            blake3: hash.to_hex().to_string(),
        })
    }
}
