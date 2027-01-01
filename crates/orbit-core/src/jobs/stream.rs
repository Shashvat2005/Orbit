//! Filesystem durability precedes SQLite progress. The publication intent
//! survives a crash on either side of the exclusive rename.
use super::{
    catalog::VerifiedFile,
    origin::{Info, Origin, io_size},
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

pub(super) fn set_modified(file: &File, info: &Info) -> Result<()> {
    if let Ok(seconds) = u64::try_from(info.modified)
        && let Some(t) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
    {
        file.set_modified(t)?;
    }
    Ok(())
}

pub(super) fn stage_name(binding: &str) -> Result<&str> {
    let (name, _) = binding.split_once('/').ok_or(Error::Schema)?;
    if uuid(name)? != name {
        return Err(Error::Schema);
    }
    Ok(name)
}
pub(super) fn matches_binding(file: &File, binding: &str) -> Result<()> {
    if binding.split_once('/').ok_or(Error::Schema)?.1 != fs::binding(file)? {
        return Err(Error::Verification);
    }
    Ok(())
}

pub(super) fn exists(parent: &File, name: &OsStr) -> Result<bool> {
    match sys::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn leaf(path: &str) -> Result<&OsStr> {
    Path::new(path).file_name().ok_or(Error::InvalidPath)
}

impl Run<'_> {
    pub(super) fn parent(&self, item: &Item) -> Result<File> {
        let _scope = profile::span("parent");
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
        let _scope = profile::span("conflict");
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
        self.hash_into(file, start, len, &mut vec![0; io_size(self.e)])
    }

    fn hash_into(
        &self,
        file: &mut File,
        start: u64,
        len: u64,
        buf: &mut [u8],
    ) -> Result<blake3::Hasher> {
        file.seek(SeekFrom::Start(start))?;
        let mut hash = blake3::Hasher::new();
        let mut left = len;
        while left > 0 {
            if (len - left).is_multiple_of(4 * 1024 * 1024) {
                self.check()?
            }
            let n = left.min(buf.len() as u64) as usize;
            profile::time("verify_read", || file.read_exact(&mut buf[..n]))?;
            profile::time("verify_hash", || {
                hash.update(&buf[..n]);
            });
            left -= n as u64;
        }
        Ok(hash)
    }

    // Caller holds the immediate transaction across the capacity check and
    // reservation. No streaming, prefix hashing or network I/O under this lock.
    pub(super) fn reserve(&self, remaining: u64, item: &Item) -> Result<()> {
        let _scope = profile::span("reserve");
        let tx = &self.e.conn;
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
            "UPDATE jobs SET reserved=?,current_item=? WHERE id=?",
            params![remaining as i64, item.id, self.job.spec.id],
        )?;
        Ok(())
    }

    fn stage(&self, item: &mut Item) -> Result<(File, blake3::Hasher)> {
        let _scope = profile::span("stage");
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
                profile::time("file_sync", || file.sync_all())?;
                self.reset_prefix(item)?;
                return Ok((file, blake3::Hasher::new()));
            }
        }
        // A new random name avoids adopting or removing an orphan if the
        // process died before saving the inode binding.
        let name = uuid("")?;
        let file = profile::time("create_stage", || {
            fs::create(&self.e.staging, name.as_ref())
        })?;
        profile::time("dir_sync", || self.e.staging.sync_all())?;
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

    fn checkpoint_hold(&self, bytes: u64, point: &str) {
        if self.e.test_store
            && bytes == 2 * u64::from(self.job.spec.checkpoint) * 1024
            && std::env::var("ORBIT_TEST_CHECKPOINT_HOLD").as_deref() == Ok(point)
        {
            eprintln!("ORBIT_CHECKPOINT {point}");
            thread::sleep(Duration::from_secs(3));
        }
    }

    fn transfer_file(&self, item: &mut Item, origin: &mut Origin<'_>, info: &Info) -> Result<()> {
        if !CHECKPOINT_KIB.contains(&self.job.spec.checkpoint) {
            return Err(Error::Schema);
        }
        let (mut file, mut hash) = if item.binding.is_none() {
            let tx = self.e.writer()?;
            self.check()?;
            self.record_source(item, info)?;
            self.reserve(info.size, item)?;
            let stage = self.stage(item)?;
            profile::time("prepare_commit", || tx.commit())?;
            stage
        } else {
            let stage = self.stage(item)?;
            let tx = self.e.writer()?;
            self.record_source(item, info)?;
            self.reserve(info.size - item.offset, item)?;
            profile::time("prepare_commit", || tx.commit())?;
            stage
        };
        let start = Instant::now();
        let base = item.offset;
        let mut scratch = vec![0; io_size(self.e)];
        let mut ranges = Vec::with_capacity(4);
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
            let mut read = 0_i64;
            let mut written = 0_i64;
            // A logical durability interval contains at most four original
            // protocol ranges. Save only their offsets, lengths and digests.
            ranges.clear();
            let end = item.offset + count;
            let mut cursor = item.offset;
            let source = (|| -> Result<()> {
                while cursor < end {
                    if cursor != item.offset {
                        self.check()?;
                        self.parent(item)?;
                    }
                    let len = (end - cursor).min(origin::MAX_RANGE);
                    let digest = origin.read(&item.src, info, cursor, len, |data| {
                        read += data.len() as i64;
                        profile::time("stage_write", || file.write_all(data))?;
                        profile::time("prefix_hash", || {
                            hash.update(data);
                        });
                        written += data.len() as i64;
                        Ok(())
                    })?;
                    ranges.push((cursor, len, digest));
                    cursor += len;
                }
                Ok(())
            })();
            let network = if self.job.spec.source.is_some() {
                read
            } else {
                0
            };
            if source.is_err() {
                self.e.conn.execute("UPDATE jobs SET read_bytes=read_bytes+?,network_received=network_received+?,written=written+? WHERE id=?",
                    params![read,network,written,self.job.spec.id])?;
            }
            source?;
            if end == info.size {
                set_modified(&file, info)?;
            }
            profile::time("file_sync", || file.sync_all())?;
            for &(offset, len, digest) in &ranges {
                if self
                    .hash_into(&mut file, offset, len, &mut scratch)?
                    .finalize()
                    != digest
                {
                    return Err(Error::Verification);
                }
            }
            item.offset = end;
            item.digest = Some(hash.finalize().to_hex().to_string());
            let bytes = item.offset - base;
            let speed = (bytes as f64 / start.elapsed().as_secs_f64()) as i64;
            let speed = if rate > 0 {
                speed.min(rate as i64)
            } else {
                speed
            };
            self.checkpoint_hold(bytes, "before");
            let tx = self.e.writer()?;
            self.check()?;
            tx.execute(
                "UPDATE transfer_items SET offset=?,digest=?,updated=unixepoch() WHERE id=?",
                params![item.offset as i64, item.digest, item.id],
            )?;
            tx.execute("UPDATE jobs SET reserved=?,read_bytes=read_bytes+?,network_received=network_received+?,written=written+?,speed=?,retries=0 WHERE id=?",
                params![(info.size-item.offset) as i64,read,network,written,speed,self.job.spec.id])?;
            profile::time("checkpoint_commit", || tx.commit())?;
            self.checkpoint_hold(bytes, "after");
            self.pace(start, bytes)?;
        }
        let digest = hash.finalize();
        // Empty or already checkpointed stages did not pass the last write.
        if base == info.size {
            set_modified(&file, info)?;
            profile::time("file_sync", || file.sync_all())?;
        }
        let verified = VerifiedFile::check(&file.metadata()?, info.size, digest, || {
            Ok(self
                .hash_into(&mut file, 0, info.size, &mut scratch)?
                .finalize())
        })?;
        profile::time("intent_commit", || {
            self.e.conn.execute(
            "UPDATE transfer_items SET state='publishing',digest=?,updated=unixepoch() WHERE id=?",
            params![digest.to_hex().as_str(), item.id],
        )
        })?;
        if origin.inspect(&item.src)? != *info {
            return Err(Error::Changed);
        }
        self.publish(item, Some(verified))
    }

    fn publish(&self, item: &Item, verified: Option<VerifiedFile>) -> Result<()> {
        let _scope = profile::span("publish");
        let tx = self.e.writer()?;
        let parent = self.rename_stage(item)?;
        self.finish(tx, item, &parent, verified)
    }

    // Caller holds the publication transaction and syncs both directories
    // before committing any success. No network requests inside this lock.
    pub(super) fn rename_stage(&self, item: &Item) -> Result<File> {
        let binding = item.binding.as_deref().ok_or(Error::Schema)?;
        let stage = stage_name(binding)?;
        self.check()?;
        let parent = self.parent(item)?;
        if item.directory {
            matches_binding(&fs::child(&self.e.staging, stage)?, binding)?;
        } else {
            matches_binding(&fs::regular(&self.e.staging, stage.as_ref())?, binding)?;
        }
        let _rename = profile::span("rename");
        sys::renameat_with(
            &self.e.staging,
            stage,
            &parent,
            leaf(&item.dst)?,
            RenameFlags::NOREPLACE,
        )?;
        drop(_rename);
        Ok(parent)
    }

    fn finish(
        &self,
        tx: rusqlite::Transaction<'_>,
        item: &Item,
        parent: &File,
        verified: Option<VerifiedFile>,
    ) -> Result<()> {
        profile::time("dir_sync", || parent.sync_all())
            .and_then(|()| profile::time("dir_sync", || self.e.staging.sync_all()))
            .map_err(|_| Error::Published)?;
        if item.directory {
            tx.execute(
                "UPDATE transfer_items SET state='listing',updated=unixepoch() WHERE id=?",
                [&item.id],
            )?;
        } else {
            verified
                .ok_or(Error::PublicationPending)?
                .complete(&tx, self.job, item)
                .map_err(|_| Error::PublicationPending)?;
        }
        profile::time("finish_commit", || tx.commit()).map_err(|_| Error::PublicationPending)?;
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
        let (verified, snapshot) = if item.directory {
            (None, None)
        } else {
            let mut file = fs::regular(parent, leaf(&item.dst)?).map_err(|_| Error::Published)?;
            matches_binding(&file, binding)?;
            let expected =
                blake3::Hash::from_hex(item.digest.as_deref().ok_or(Error::Verification)?)
                    .map_err(|_| Error::Verification)?;
            let before = crate::copy::Snapshot::of(&file)?;
            let proof = VerifiedFile::check(&file.metadata()?, item.size, expected, || {
                Ok(self.hash(&mut file, 0, item.size)?.finalize())
            })?;
            (Some(proof), Some(before))
        };
        // Keep the potentially long recovery read outside the writer lock.
        // Revalidate the live parent and name before accepting the result.
        let tx = self.e.writer()?;
        self.check()?;
        let parent = self.parent(item)?;
        let target = if item.directory {
            fs::child(&parent, leaf(&item.dst)?)
        } else {
            fs::regular(&parent, leaf(&item.dst)?)
        }
        .map_err(|_| Error::Published)?;
        matches_binding(&target, binding)?;
        if let Some(before) = snapshot
            && crate::copy::Snapshot::of(&target)? != before
        {
            return Err(Error::Verification);
        }
        self.finish(tx, item, &parent, verified)?;
        Ok(true)
    }

    pub(super) fn record_source(&self, item: &Item, info: &Info) -> Result<()> {
        let _scope = profile::span("record_source");
        if item.version.is_none() {
            self.e.conn.execute(
                "UPDATE transfer_items SET size=?,version=?,parent=?,directory=? WHERE id=?",
                params![
                    info.size as i64,
                    info.version,
                    item.parent,
                    item.directory,
                    item.id
                ],
            )?;
        }
        Ok(())
    }
    pub fn copy_item(&self, item: &mut Item, origin: &mut Origin<'_>) -> Result<()> {
        portable_path(&item.dst)?;
        // A stored digest alone cannot associate bytes with a source
        // generation. Never pair an old prefix with newly observed metadata.
        if (item.binding.is_some() || item.offset != 0 || item.state == "publishing")
            && (item.version.is_none() || item.parent.is_none())
        {
            return Err(Error::Verification);
        }
        let parent = self.parent(item)?;
        if self.reconcile(item, &parent)? {
            return Ok(());
        }
        let info = origin.inspect(&item.src)?;
        if let Some(version) = &item.version {
            if *version != info.version
                || item.size != info.size
                || item.directory != info.directory
            {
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
            item.directory = info.directory;
            if item.directory {
                self.record_source(item, &info)?;
            }
        }
        if item.directory {
            return self.directory_item(item, &parent, origin, &info);
        }
        self.choose_target(item, &parent)?;
        self.transfer_file(item, origin, &info)
    }
}

// Preserve spelling. Refuse names which cannot be represented unchanged on
// mainstream desktop targets. Filesystem-specific aliases still meet NOREPLACE.
pub(super) fn portable_path(path: &str) -> Result<()> {
    for name in path.split('/') {
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        if name.ends_with([' ', '.'])
            || name.contains(['<', '>', ':', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (matches!(stem.get(..3), Some("COM" | "LPT"))
                && matches!(stem.as_bytes().get(3..), Some([b'1'..=b'9'])))
        {
            return Err(Error::Unsupported);
        }
    }
    Ok(())
}

fn join(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}

impl Run<'_> {
    fn check_recursion(&self, item: &Item) -> Result<()> {
        let spec = &self.job.spec;
        if spec.source.is_some() || spec.from_share != spec.to_share || item.src != spec.from {
            return Ok(());
        }
        let root = self.e.root(spec.from_share, false)?;
        let src = fs::descend(root.try_clone()?, &fs::components(Path::new(&item.src))?)?;
        let binding = fs::binding(&src)?;
        let mut dir = root;
        let parts = fs::components(Path::new(&item.dst))?;
        for name in parts.iter().take(parts.len().saturating_sub(1)) {
            if binding == fs::binding(&dir)? {
                return Err(Error::InvalidPath);
            }
            dir = fs::child(&dir, name)?;
        }
        if binding == fs::binding(&dir)? {
            return Err(Error::InvalidPath);
        }
        Ok(())
    }

    fn directory_item(
        &self,
        item: &mut Item,
        parent: &File,
        origin: &mut Origin<'_>,
        before: &Info,
    ) -> Result<()> {
        let _scope = profile::span("directory");
        self.check_recursion(item)?;
        if item.binding.is_none() {
            self.choose_target(item, parent)?;
            let name = uuid("")?;
            let dir = profile::time("create_dir", || fs::create_dir(&self.e.staging, &name))?;
            let binding = format!("{name}/{}", fs::binding(&dir)?);
            profile::time("dir_sync", || self.e.staging.sync_all())?;
            self.e.conn.execute(
                "UPDATE transfer_items SET state='publishing',binding=? WHERE id=?",
                params![binding, item.id],
            )?;
            item.binding = Some(binding);
            return self.publish(item, None);
        }
        let binding = item.binding.clone().ok_or(Error::Schema)?;
        if exists(&self.e.staging, stage_name(&binding)?.as_ref())? {
            self.choose_target(item, parent)?;
            self.e.conn.execute(
                "UPDATE transfer_items SET state='publishing' WHERE id=?",
                [&item.id],
            )?;
            return self.publish(item, None);
        }
        let dir = fs::child(parent, leaf(&item.dst)?)?;
        matches_binding(&dir, &binding)?;
        let parent_id = fs::binding(&dir)?;
        let batch = origin.page(&item.src, item.cursor, before)?;
        if item.cursor > 0 && item.digest.as_deref() != Some(&batch.previous) {
            return Err(Error::Changed);
        }
        if blake3::Hash::from_hex(&batch.digest).is_err() {
            return Err(Error::Protocol);
        }
        let tx = self.e.writer()?;
        self.check()?;
        let count: u32 = tx.query_row(
            "SELECT items FROM jobs WHERE id=?",
            [&self.job.spec.id],
            |r| r.get(0),
        )?;
        if count + batch.names.len() as u32 > 250000 {
            return Err(Error::Limit);
        }
        for name in &batch.names {
            if fs::components(Path::new(name))?.len() != 1 {
                return Err(Error::InvalidPath);
            }
            let src = join(&item.src, name);
            let dst = join(&item.dst, name);
            fs::components(Path::new(&src))?;
            fs::components(Path::new(&dst))?;
            let n=tx.execute("INSERT INTO transfer_items(id,job,src,dst,parent) VALUES(?,?,?,?,?) ON CONFLICT(job,src) DO NOTHING",
                params![uuid("")?,self.job.spec.id,src,dst,parent_id])?;
            if n != 1 {
                return Err(Error::Changed);
            }
        }
        let state = if batch.more { "listing" } else { "completed" };
        tx.execute("UPDATE transfer_items SET cursor=cursor+?,digest=?,state=?,updated=unixepoch() WHERE id=?",
            params![batch.names.len() as i64,batch.digest,state,item.id])?;
        profile::time("page_commit", || tx.commit())?;
        Ok(())
    }
}
