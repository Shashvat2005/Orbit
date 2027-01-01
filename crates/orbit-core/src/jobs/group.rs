//! Bounded groups of new, same-parent files. SQLite orders three fences:
//! registered empty stages -> verified publication intents -> synced results.
//! The ordinary per-item path recovers every intermediate state.
use super::{
    catalog::VerifiedFile,
    origin::{FRAME, Info, Origin},
    scheduler::{Item, Run},
    stream::{exists, leaf, portable_path},
    *,
};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    thread,
    time::{Duration, Instant},
};

pub(super) const MAX_FILES: usize = 32;
pub(super) const MAX_BYTES: u64 = 1024 * 1024;

struct Member {
    item: Item,
    source: Info,
    stage: File,
    digest: blake3::Hash,
    verified: Option<VerifiedFile>,
}

impl Member {
    fn verify(&mut self, buf: &mut [u8]) -> Result<()> {
        let file = &mut self.stage;
        stream::set_modified(file, &self.source)?;
        // Data and timestamps have both been set before the single file sync.
        // Each member is exactly one whole verified range.
        file.sync_all()?;
        let metadata = file.metadata()?;
        self.verified = Some(VerifiedFile::check(
            &metadata,
            self.source.size,
            self.digest,
            || {
                file.rewind()?;
                let bytes = &mut buf[..self.source.size as usize];
                file.read_exact(bytes)?;
                Ok(blake3::hash(bytes))
            },
        )?);
        Ok(())
    }
}

fn verify_group(files: &mut [Member], workers: usize, hold: bool) -> Result<()> {
    let _scope = profile::span("sync_and_verify");
    let width = files.len().div_ceil(workers);
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for (index, stripe) in files.chunks_mut(width).enumerate() {
            handles.push(
                thread::Builder::new()
                    .name("orbit-sync".into())
                    .spawn_scoped(scope, move || {
                        if hold && index == 0 {
                            eprintln!("ORBIT_HOLD verifying");
                            thread::sleep(Duration::from_secs(2));
                        }
                        let mut scratch = vec![0; FRAME];
                        stripe.iter_mut().try_for_each(|f| f.verify(&mut scratch))
                    })?,
            );
        }
        for handle in handles {
            handle.join().map_err(|_| Error::Unavailable)??;
        }
        Ok(())
    })
}

impl Run<'_> {
    pub(super) fn can_group(&self, item: &Item) -> bool {
        self.job.spec.rate == 0
            && item.state == "queued"
            && item.binding.is_none()
            && item.version.is_none()
            && item.offset == 0
            && item.parent.is_some()
            && !item.directory
    }

    fn candidates(&self, first: &Item, origin: &mut Origin<'_>) -> Result<Vec<(Item, Info)>> {
        let _scope = profile::span("candidates");
        // Release the reader before consulting a remote source. A bound
        // member (including an interrupted preparation) is always scalar.
        let mut stmt = self.e.conn.prepare_cached(
            "SELECT id,src,dst,parent,version,binding,offset,directory FROM transfer_items
            WHERE job=? AND state='queued' ORDER BY rowid LIMIT ?",
        )?;
        let items = stmt
            .query_map(params![self.job.spec.id, MAX_FILES as i64], |r| {
                Ok(Item {
                    id: r.get(0)?,
                    src: r.get(1)?,
                    dst: r.get(2)?,
                    parent: r.get(3)?,
                    version: r.get(4)?,
                    binding: r.get(5)?,
                    offset: r.get::<_, i64>(6)? as u64,
                    directory: r.get(7)?,
                    state: "queued".into(),
                    ..Item::default()
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if items.len() < 2 || items[0].id != first.id {
            return Ok(Vec::new());
        }
        let parent = self.parent(first)?;
        let limit = MAX_BYTES.min(u64::from(self.job.spec.checkpoint) * 1024);
        let mut bytes = 0;
        let mut eligible = Vec::new();
        for item in items {
            if !self.can_group(&item)
                || item.parent != first.parent
                || Path::new(&item.dst).parent() != Path::new(&first.dst).parent()
                || portable_path(&item.dst).is_err()
                || exists(&parent, leaf(&item.dst)?)?
            {
                break;
            }
            self.check()?;
            let source = match origin.inspect(&item.src) {
                Ok(s) => s,
                Err(Error::Missing | Error::Unsupported | Error::InvalidPath) => break,
                Err(err) => return Err(err),
            };
            if source.directory || source.size > FRAME as u64 || bytes + source.size > limit {
                break;
            }
            if eligible.is_empty() && !origin.can_group()? {
                break;
            }
            bytes += source.size;
            eligible.push((item, source));
        }
        Ok(eligible)
    }

    fn prepare_group(&self, candidates: Vec<(Item, Info)>, bytes: u64) -> Result<Vec<Member>> {
        let tx = self.e.writer()?;
        self.check()?;
        let total: i64 = tx.query_row(
            "SELECT total FROM jobs WHERE id=?",
            [&self.job.spec.id],
            |r| r.get(0),
        )?;
        if bytes > (1 << 40) - total as u64 {
            return Err(Error::Limit);
        }
        self.reserve(bytes, &candidates[0].0)?;
        let mut files = Vec::with_capacity(candidates.len());
        for (mut item, source) in candidates {
            let name = uuid("")?;
            let stage = profile::time("create_stage", || {
                fs::create(&self.e.staging, name.as_ref())
            })?;
            item.binding = Some(format!("{name}/{}", fs::binding(&stage)?));
            tx.prepare_cached("UPDATE transfer_items SET binding=?,size=?,version=? WHERE id=?")?
                .execute(params![
                    item.binding,
                    source.size as i64,
                    source.version,
                    item.id
                ])?;
            files.push(Member {
                item,
                source,
                stage,
                digest: blake3::hash(&[]),
                verified: None,
            });
        }
        profile::time("dir_sync", || self.e.staging.sync_all())?;
        profile::time("prepare_commit", || tx.commit())?;
        Ok(files)
    }

    fn stage_group(&self, files: &mut [Member], origin: &mut Origin<'_>) -> Result<()> {
        let entries = files
            .iter()
            .map(|f| (f.item.src.as_str(), &f.source))
            .collect::<Vec<_>>();
        let digests = origin.read_group(&entries, |i, data| {
            self.check()?;
            let mut file = &files[i].stage;
            profile::time("stage_write", || file.write_all(data))?;
            Ok(())
        })?;
        for (member, digest) in files.iter_mut().zip(digests) {
            member.digest = digest;
        }
        let hold = self.e.test_store
            && std::env::var("ORBIT_TEST_BATCH_HOLD").as_deref() == Ok("verifying");
        verify_group(files, self.sync_width, hold)?;
        profile::count("group_file_sync", files.len());
        profile::count("group_verify_read", files.len());
        Ok(())
    }

    fn commit_group(&self, files: &[Member], bytes: u64, start: Instant) -> Result<()> {
        let tx = self.e.writer()?;
        self.check()?;
        for file in files {
            tx.prepare_cached("UPDATE transfer_items SET offset=size,digest=?,state='publishing',updated=unixepoch() WHERE id=?")?
                .execute(params![file.digest.to_hex().as_str(),file.item.id])?;
        }
        let speed = (bytes as f64 / start.elapsed().as_secs_f64()) as i64;
        let n = bytes as i64;
        let remote = if self.job.spec.source.is_some() { n } else { 0 };
        tx.execute("UPDATE jobs SET reserved=0,read_bytes=read_bytes+?,written=written+?,network_received=network_received+?,
            speed=?,retries=0 WHERE id=?",params![n,n,remote,speed,self.job.spec.id])?;
        profile::time("intent_commit", || tx.commit())?;
        Ok(())
    }

    fn publish_group(&self, files: &[Member]) -> Result<()> {
        let tx = self.e.writer()?;
        let parent = self.parent(&files[0].item)?;
        for (i, file) in files.iter().enumerate() {
            // Reopen and compare each parent and stage identity. NOREPLACE
            // remains authoritative even when a name appeared during I/O.
            self.rename_stage(&file.item)?;
            if i == 0 {
                self.hold_group("renamed")
            }
        }
        profile::time("dir_sync", || parent.sync_all())
            .and_then(|()| profile::time("dir_sync", || self.e.staging.sync_all()))
            .map_err(|_| Error::Published)?;
        self.hold_group("synced");
        for file in files {
            file.verified
                .as_ref()
                .ok_or(Error::PublicationPending)?
                .complete(&tx, self.job, &file.item)
                .map_err(|_| Error::PublicationPending)?;
        }
        profile::time("finish_commit", || tx.commit()).map_err(|_| Error::PublicationPending)?;
        Ok(())
    }

    fn hold_group(&self, point: &str) {
        // Fault-injection window for the disposable process lab only.
        if self.e.test_store && std::env::var("ORBIT_TEST_BATCH_HOLD").as_deref() == Ok(point) {
            eprintln!("ORBIT_HOLD {point}");
            thread::sleep(Duration::from_secs(2));
        }
    }

    pub(super) fn try_group(&self, first: &Item, origin: &mut Origin<'_>) -> Result<bool> {
        let start = Instant::now();
        let candidates = self.candidates(first, origin)?;
        if candidates.len() < 2 {
            return Ok(false);
        }
        let bytes = candidates.iter().map(|(_, s)| s.size).sum();
        let mut files = self.prepare_group(candidates, bytes)?;
        self.hold_group("prepared");
        self.check()?;
        self.stage_group(&mut files, origin)?;
        self.commit_group(&files, bytes, start)?;
        self.hold_group("intent");
        for file in &files {
            self.check()?;
            if origin.inspect(&file.item.src)? != file.source {
                return Err(Error::Changed);
            }
        }
        self.publish_group(&files)?;
        Ok(true)
    }
}
