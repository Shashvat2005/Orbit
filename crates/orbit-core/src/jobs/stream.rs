//! Filesystem durability precedes SQLite progress. The publication intent
//! survives a crash on either side of the exclusive rename.
use super::{
    origin::{FRAME, Info, Origin},
    scheduler::{Item, Run},
    *,
};
use rustix::fs::{self as sys, AtFlags, RenameFlags};
use std::{
    ffi::OsStr,
    fs::File,
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    thread,
    time::{Duration, Instant, SystemTime},
};

fn stage_name(binding: &str) -> Result<&str> {
    let (name, _) = binding.split_once('/').ok_or(Error::Schema)?;
    if uuid(name)? != name {
        return Err(Error::Schema);
    }
    Ok(name)
}
fn matches_binding(file: &File, binding: &str) -> Result<()> {
    if binding.split_once('/').ok_or(Error::Schema)?.1 != fs::binding(file)? {
        return Err(Error::Verification);
    }
    Ok(())
}

fn exists(parent: &File, name: &OsStr) -> Result<bool> {
    match sys::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn leaf(path: &str) -> Result<&OsStr> {
    Path::new(path).file_name().ok_or(Error::InvalidPath)
}

impl Run<'_> {
    fn parent(&self, item: &Item) -> Result<File> {
        let parts = fs::components(Path::new(&item.dst))?;
        let (_, dirs) = parts.split_last().ok_or(Error::InvalidPath)?;
        let parent = fs::descend(self.e.root(self.job.spec.to_share, true)?, dirs)?;
        if let Some(id) = &item.parent
            && *id != fs::binding(&parent)?
        {
            return Err(Error::Changed);
        }
        Ok(parent)
    }

    fn choose_target(&self, item: &mut Item, parent: &File) -> Result<()> {
        let name = leaf(&item.dst)?;
        if !exists(parent, name)? {
            return Ok(());
        }
        if self.job.policy != Conflict::KeepBoth {
            return Err(Error::Conflict);
        }
        let path = Path::new(&item.dst);
        let stem = path
            .file_stem()
            .and_then(OsStr::to_str)
            .ok_or(Error::InvalidPath)?;
        let ext = path
            .extension()
            .and_then(OsStr::to_str)
            .map_or(String::new(), |v| format!(".{v}"));
        for i in 2..=1000 {
            let next = format!("{stem} ({i}){ext}");
            if !exists(parent, next.as_ref())? {
                let new = path.with_file_name(next);
                fs::components(&new)?;
                item.dst = new.to_str().ok_or(Error::InvalidPath)?.to_owned();
                self.e.conn.execute(
                    "UPDATE transfer_items SET dst=? WHERE id=?",
                    params![item.dst, item.id],
                )?;
                return Ok(());
            }
        }
        Err(Error::Limit)
    }

    fn hash(&self, file: &mut File, start: u64, len: u64) -> Result<blake3::Hasher> {
        file.seek(SeekFrom::Start(start))?;
        let mut hash = blake3::Hasher::new();
        let mut buf = vec![0; FRAME];
        let mut left = len;
        while left > 0 {
            if (len - left).is_multiple_of(4 * 1024 * 1024) {
                self.check()?
            }
            let n = left.min(FRAME as u64) as usize;
            file.read_exact(&mut buf[..n])?;
            hash.update(&buf[..n]);
            left -= n as u64;
        }
        Ok(hash)
    }

    fn reserve(&self, remaining: u64) -> Result<()> {
        let tx = self.e.writer()?;
        let other: i64 = tx.query_row(
            "SELECT coalesce(sum(reserved),0) FROM jobs WHERE id<>?",
            [&self.job.spec.id],
            |r| r.get(0),
        )?;
        let space = sys::fstatvfs(&self.e.staging)?;
        let available = space.f_bavail.saturating_mul(space.f_frsize);
        if available.saturating_sub(other as u64) < remaining + 64 * 1024 * 1024 {
            return Err(Error::Io(ErrorKind::StorageFull));
        }
        tx.execute(
            "UPDATE jobs SET reserved=? WHERE id=?",
            params![remaining as i64, self.job.spec.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn stage(&self, item: &mut Item) -> Result<(File, blake3::Hasher)> {
        if let Some(binding) = &item.binding {
            let path = stage_name(binding)?;
            if exists(&self.e.staging, path.as_ref())? {
                let mut file = fs::writable_stage(&self.e.staging, path.as_ref())?;
                matches_binding(&file, binding)?;
                if file.metadata()?.len() >= item.offset {
                    let hash = self.hash(&mut file, 0, item.offset)?;
                    if item.offset == 0
                        || item.digest.as_deref() == Some(hash.finalize().to_hex().as_str())
                    {
                        file.set_len(item.offset)?;
                        return Ok((file, hash));
                    }
                }
                // The prefix is not the one this job committed. Only a
                // positively identified private stage can be truncated.
                file.set_len(0)?;
                file.rewind()?;
                file.sync_all()?;
                self.reset_prefix(item)?;
                return Ok((file, blake3::Hasher::new()));
            }
        }
        // A new random name avoids adopting or removing an orphan if the
        // process died before saving the inode binding.
        let name = uuid("")?;
        let file = fs::create(&self.e.staging, name.as_ref())?;
        self.e.staging.sync_all()?;
        item.binding = Some(format!("{name}/{}", fs::binding(&file)?));
        self.reset_prefix(item)?;
        Ok((file, blake3::Hasher::new()))
    }

    fn reset_prefix(&self, item: &mut Item) -> Result<()> {
        item.offset = 0;
        item.digest = None;
        self.e.conn.execute(
            "UPDATE transfer_items SET binding=?,offset=0,digest=NULL WHERE id=?",
            params![item.binding, item.id],
        )?;
        Ok(())
    }

    fn pace(&self, start: Instant, bytes: u64) -> Result<()> {
        let rate = self.job.spec.rate;
        if rate > 0 {
            let target = Duration::from_secs_f64(bytes as f64 / rate as f64);
            while start.elapsed() < target {
                self.check()?;
                thread::sleep(
                    target
                        .saturating_sub(start.elapsed())
                        .min(Duration::from_millis(80)),
                );
            }
        }
        Ok(())
    }

    fn transfer_file(&self, item: &mut Item, origin: &mut Origin<'_>, info: &Info) -> Result<()> {
        let (mut file, mut hash) = self.stage(item)?;
        self.reserve(info.size - item.offset)?;
        let start = Instant::now();
        let base = item.offset;
        while item.offset < info.size {
            self.check()?;
            self.parent(item)?;
            let mut count =
                (info.size - item.offset).min(u64::from(self.job.spec.checkpoint) * 1024);
            // Pace at bounded range boundaries. Slow clients never hold a
            // socket half-way through an operation during a deliberate sleep.
            let rate = self.job.spec.rate;
            if rate > 0 {
                count = count.min(rate.max(1))
            }
            let mut written = 0_i64;
            let source = origin.read(&item.src, info, item.offset, count, |data| {
                file.write_all(data)?;
                hash.update(data);
                written += data.len() as i64;
                Ok(())
            });
            let network = if self.job.spec.source.is_some() {
                written
            } else {
                0
            };
            if source.is_err() {
                self.e.conn.execute("UPDATE jobs SET read_bytes=read_bytes+?,network_received=network_received+?,written=written+? WHERE id=?",
                    params![written,network,written,self.job.spec.id])?;
            }
            let digest = source?;
            file.sync_all()?;
            if self.hash(&mut file, item.offset, count)?.finalize() != digest {
                return Err(Error::Verification);
            }
            item.offset += count;
            item.digest = Some(hash.finalize().to_hex().to_string());
            let bytes = item.offset - base;
            self.pace(start, bytes)?;
            let speed = (bytes as f64 / start.elapsed().as_secs_f64()) as i64;
            let tx = self.e.writer()?;
            self.check()?;
            tx.execute(
                "UPDATE transfer_items SET offset=?,digest=?,updated=unixepoch() WHERE id=?",
                params![item.offset as i64, item.digest, item.id],
            )?;
            tx.execute("UPDATE jobs SET reserved=?,read_bytes=read_bytes+?,network_received=network_received+?,written=written+?,speed=?,retries=0 WHERE id=?",
                params![(info.size-item.offset) as i64,written,network,written,speed,self.job.spec.id])?;
            tx.commit()?;
        }
        let digest = hash.finalize();
        if file.metadata()?.len() != info.size
            || self.hash(&mut file, 0, info.size)?.finalize() != digest
        {
            return Err(Error::Verification);
        }
        if origin.inspect(&item.src)? != *info {
            return Err(Error::Changed);
        }
        if let Ok(seconds) = u64::try_from(info.modified)
            && let Some(t) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
        {
            file.set_modified(t)?;
        }
        file.sync_all()?;
        self.e.conn.execute(
            "UPDATE transfer_items SET state='publishing',digest=?,updated=unixepoch() WHERE id=?",
            params![digest.to_hex().as_str(), item.id],
        )?;
        self.publish(item)
    }

    fn publish(&self, item: &Item) -> Result<()> {
        let binding = item.binding.as_deref().ok_or(Error::Schema)?;
        let stage = stage_name(binding)?;
        let tx = self.e.writer()?;
        self.check()?;
        let parent = self.parent(item)?;
        matches_binding(&fs::regular(&self.e.staging, stage.as_ref())?, binding)?;
        sys::renameat_with(
            &self.e.staging,
            stage,
            &parent,
            leaf(&item.dst)?,
            RenameFlags::NOREPLACE,
        )?;
        self.finish(item, &parent)?;
        tx.commit()?;
        Ok(())
    }

    fn finish(&self, item: &Item, parent: &File) -> Result<()> {
        parent
            .sync_all()
            .and_then(|()| self.e.staging.sync_all())
            .map_err(|_| Error::Published)?;
        self.e.conn.execute(
            "UPDATE transfer_items SET state='completed',updated=unixepoch() WHERE id=?",
            [&item.id],
        )?;
        Ok(())
    }

    fn reconcile(&self, item: &Item, parent: &File) -> Result<bool> {
        if item.state != "publishing" {
            return Ok(false);
        }
        let binding = item.binding.as_deref().ok_or(Error::Schema)?;
        if exists(&self.e.staging, stage_name(binding)?.as_ref())? {
            return Ok(false);
        }
        // The source may already be offline. Only the committed destination
        // identity AND digest can prove that the rename succeeded.
        let mut file = fs::regular(parent, leaf(&item.dst)?).map_err(|_| Error::Published)?;
        matches_binding(&file, binding)?;
        if file.metadata()?.len() != item.size
            || item.digest.as_deref()
                != Some(
                    self.hash(&mut file, 0, item.size)?
                        .finalize()
                        .to_hex()
                        .as_str(),
                )
        {
            return Err(Error::Verification);
        }
        self.finish(item, parent)?;
        Ok(true)
    }

    pub fn copy_item(&self, item: &mut Item, origin: &mut Origin<'_>) -> Result<()> {
        let parent = self.parent(item)?;
        if self.reconcile(item, &parent)? {
            return Ok(());
        }
        let info = origin.inspect(&item.src)?;
        if let Some(version) = &item.version {
            if *version != info.version || item.size != info.size {
                return Err(Error::Changed);
            }
        } else {
            let total: i64 = self.e.conn.query_row(
                "SELECT total FROM jobs WHERE id=?",
                [&self.job.spec.id],
                |r| r.get(0),
            )?;
            if info.size > (1 << 40) - total as u64 {
                return Err(Error::Limit);
            }
            item.parent = Some(fs::binding(&parent)?);
            self.e.conn.execute(
                "UPDATE transfer_items SET size=?,version=?,parent=? WHERE id=?",
                params![info.size as i64, info.version, item.parent, item.id],
            )?;
        }
        self.choose_target(item, &parent)?;
        self.transfer_file(item, origin, &info)
    }
}
