//! Pull a bounded range on an authenticated session. The source checks the
//! connected peer first. A controller stamp only *adds* another restriction.
use super::*;
use crate::{
    Remote,
    copy::Snapshot,
    transport::Incoming,
    wire::{self, Request},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    time::{Duration, Instant},
};

pub(super) const FRAME: usize = 64 * 1024;
pub(super) const MAX_RANGE: u64 = 16 * 1024 * 1024;

// The I/O width is independent of the protocol limit and divides the
// verification control interval. Only disposable stores allow experiments.
pub(super) fn io_size(e: &Engine) -> usize {
    if e.test_store
        && let Some(kib) = std::env::var("ORBIT_BENCH_BUFFER_KIB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| matches!(n, 64 | 128 | 256 | 512 | 1024))
    {
        return kib * 1024;
    }
    256 * 1024
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Info {
    pub version: String,
    pub size: u64,
    pub modified: i64,
    pub directory: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    share: ShareId,
    path: String,
    controller: Option<String>,
    range: Option<Range>,
    page: Option<u32>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    offset: u64,
    count: u64,
    version: String,
}

fn open(e: &Engine, q: &Query) -> Result<File> {
    let _scope = profile::span("source_open");
    let parts = fs::components(Path::new(&q.path))?;
    let root = e.root(q.share, false)?;
    let Some((name, dirs)) = parts.split_last() else {
        return Ok(root);
    };
    let parent = fs::descend(root, dirs)?;
    use rustix::fs::{AtFlags, FileType, statat};
    let stat = statat(&parent, *name, AtFlags::SYMLINK_NOFOLLOW)?;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile if stat.st_nlink == 1 => fs::regular(&parent, name),
        FileType::Directory => fs::child(&parent, name),
        _ => Err(Error::Unsupported),
    }
    .map_err(|e| {
        if matches!(e, Error::Denied) {
            Error::Unsupported
        } else {
            e
        }
    })
}

fn info(file: &File, grant: &str) -> Result<Info> {
    let _scope = profile::span("snapshot");
    let snap = Snapshot::of(file)?;
    let version = blake3::hash(encode(&(&snap, grant))?.as_bytes())
        .to_hex()
        .to_string();
    let directory = file.metadata()?.is_dir();
    Ok(Info {
        version,
        size: if directory { 0 } else { snap.len },
        directory,
        modified: file.metadata()?.mtime(),
    })
}

fn stream(
    mut file: File,
    grant: &str,
    range: &Range,
    buf: &mut [u8],
    mut sink: impl FnMut(&[u8]) -> Result<()>,
) -> Result<blake3::Hash> {
    let before = info(&file, grant)?;
    if before.directory || before.version != range.version {
        return Err(Error::Changed);
    }
    if range.count == 0
        || range.count > MAX_RANGE
        || range
            .offset
            .checked_add(range.count)
            .is_none_or(|n| n > before.size)
    {
        return Err(Error::Limit);
    }
    file.seek(SeekFrom::Start(range.offset))?;
    let mut left = range.count;
    let mut digest = blake3::Hasher::new();
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        profile::time("source_read", || file.read_exact(&mut buf[..n]))
            .map_err(|_| Error::Changed)?;
        profile::time("source_hash", || {
            digest.update(&buf[..n]);
        });
        sink(&buf[..n])?;
        left -= n as u64;
    }
    if info(&file, grant)? != before {
        return Err(Error::Changed);
    }
    Ok(digest.finalize())
}

impl Engine {
    fn source_grant(&self, peer: (&str, &str), query: &Query) -> Result<String> {
        let _scope = profile::span("source_auth");
        let mut grant = self.grant_stamp(peer.0, peer.1, query.share, false)?;
        if let Some(actor) = &query.controller {
            grant.push_str(&self.grant_stamp(actor, &self.pairing(actor)?, query.share, false)?);
        }
        Ok(grant)
    }
    pub(crate) fn serve_source(
        &self,
        tls: &mut Incoming,
        seq: u32,
        peer: (&str, &str),
        q: Query,
    ) -> Result<()> {
        let _scope = profile::span("request");
        let prepare = || {
            let grant = self.source_grant(peer, &q)?;
            let file = open(self, &q)?;
            let descriptor = info(&file, &grant)?;
            if self.source_grant(peer, &q)? != grant {
                return Err(Error::Denied);
            }
            Ok((grant, file, descriptor))
        };
        let (grant, file, descriptor) = match prepare() {
            Ok(v) => v,
            Err(e) => return wire::reply(tls, seq, Err(e)),
        };
        if let Some(offset) = q.page {
            let result = listing(&file, offset).and_then(|page| {
                if self.source_grant(peer, &q)? != grant {
                    return Err(Error::Denied);
                }
                if info(&open(self, &q)?, &grant)? != descriptor {
                    return Err(Error::Changed);
                }
                Ok(json!((descriptor, page)))
            });
            return wire::reply(tls, seq, result);
        }
        let Some(range) = &q.range else {
            return wire::reply(tls, seq, Ok(json!(descriptor)));
        };
        wire::reply(&mut *tls, seq, Ok(json!({"count":range.count})))?;
        let mut sent = 0_i64;
        let mut buf = vec![0; io_size(self)];
        let result = stream(file, &grant, range, &mut buf, |data| {
            for part in data.chunks(FRAME) {
                if self.source_grant(peer, &q)? != grant {
                    return Err(Error::Denied);
                }
                profile::time("frame_write", || wire::frame(&mut *tls, part, FRAME))?;
                sent += part.len() as i64;
            }
            Ok(())
        })
        .and_then(|digest| {
            if self.source_grant(peer, &q)? != grant {
                return Err(Error::Denied);
            }
            if info(&open(self, &q)?, &grant)? != descriptor {
                return Err(Error::Changed);
            }
            Ok(json!({"digest":digest.to_hex().as_str()}))
        });
        profile::time("traffic_commit", || {
            self.conn.execute("UPDATE traffic SET sent=sent+?", [sent])
        })?;
        if self.test_store && result.is_ok() && std::env::var_os("ORBIT_TEST_RANGE_TRACE").is_some()
        {
            eprintln!("ORBIT_RANGE {} {}", range.offset, range.count);
        }
        wire::frame(&mut *tls, &[], FRAME)?;
        wire::reply(tls, seq, result)
    }
}

impl Remote<'_> {
    pub fn transfer(&mut self, command: TransferCommand) -> Result<Value> {
        self.call(Request::Transfer { command })
    }
}
pub(super) struct Origin<'a> {
    e: &'a Engine,
    job: &'a Job,
    session: Option<(Remote<'a>, Instant)>,
    last_use: Instant,
    scratch: Vec<u8>,
    width: usize,
}

impl<'a> Origin<'a> {
    pub fn new(e: &'a Engine, job: &'a Job) -> Result<Self> {
        Ok(Self {
            e,
            job,
            session: None,
            last_use: Instant::now(),
            scratch: Vec::new(),
            width: io_size(e),
        })
    }
    fn query(&self, path: &str, range: Option<Range>) -> Query {
        // Upload: controller is the source device itself. Download: the owner
        // is acting locally. Only a third device needs an extra read grant.
        let controller = self
            .job
            .caller()
            .filter(|(fp, _)| Some(*fp) != self.job.spec.source.as_deref())
            .map(|(fp, _)| fp.to_owned());
        Query {
            share: self.job.spec.from_share,
            path: path.to_owned(),
            controller,
            range,
            page: None,
        }
    }
    fn session(&mut self) -> Result<&mut Remote<'a>> {
        Ok(self.connection()?.0)
    }
    fn connection(&mut self) -> Result<(&mut Remote<'a>, &mut Vec<u8>)> {
        if self.session.as_ref().is_none_or(|(remote, opened)| {
            // Prefix rehash or final verification may take longer than the
            // server read deadline. Never get stuck retrying a stale socket.
            remote.seq >= 250
                || opened.elapsed() > Duration::from_secs(90)
                || self.last_use.elapsed() > Duration::from_secs(5)
        }) {
            let peer = self.job.spec.source.as_deref().ok_or(Error::Protocol)?;
            let (addr, lan): (String, bool) = self
                .e
                .conn
                .query_row(
                    "SELECT address,lan FROM routes WHERE peer=? AND epoch=?",
                    params![peer, self.e.pairing(peer)?],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(Error::Network)?;
            let _connect = profile::span("connect");
            self.session = Some((
                self.e
                    .remote(peer, addr.parse().map_err(|_| Error::Schema)?, lan)?,
                Instant::now(),
            ));
        }
        self.last_use = Instant::now();
        self.session
            .as_mut()
            .map(|s| (&mut s.0, &mut self.scratch))
            .ok_or(Error::Network)
    }
    pub fn inspect(&mut self, src: &str) -> Result<Info> {
        let _scope = profile::span("inspect");
        let query = self.query(src, None);
        if self.job.spec.source.is_none() {
            return info(&open(self.e, &query)?, "");
        }
        let v = self.session()?.call(Request::Source { query })?;
        let descriptor: Info = serde_json::from_value(v).map_err(|_| Error::Protocol)?;
        if blake3::Hash::from_hex(&descriptor.version).is_err() {
            return Err(Error::Protocol);
        }
        Ok(descriptor)
    }

    pub fn page(&mut self, src: &str, offset: u32, before: &Info) -> Result<Batch> {
        let _scope = profile::span("list_page");
        let mut query = self.query(src, None);
        query.page = Some(offset);
        if self.job.spec.source.is_none() {
            let file = open(self.e, &query)?;
            let page = listing(&file, offset)?;
            if info(&file, "")? != *before || self.inspect(src)? != *before {
                return Err(Error::Changed);
            }
            return Ok(page);
        }
        let v = self.session()?.call(Request::Source { query })?;
        let (after, page): (Info, Batch) =
            serde_json::from_value(v).map_err(|_| Error::Protocol)?;
        if after != *before {
            return Err(Error::Changed);
        }
        if page.names.len() > BATCH || (page.more && page.names.len() != BATCH) {
            return Err(Error::Protocol);
        }
        Ok(page)
    }

    pub fn read(
        &mut self,
        src: &str,
        before: &Info,
        offset: u64,
        count: u64,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<blake3::Hash> {
        let _scope = profile::span("range");
        let range = Range {
            offset,
            count,
            version: before.version.clone(),
        };
        self.scratch.resize(self.width, 0);
        if self.job.spec.source.is_none() {
            return stream(
                open(self.e, &self.query(src, None))?,
                "",
                &range,
                &mut self.scratch,
                sink,
            );
        }
        let query = self.query(src, Some(range));
        let (peer, buf) = self.connection()?;
        let header = peer.call(Request::Source { query })?;
        if header["count"] != count {
            return Err(Error::Protocol);
        }
        let mut left = count;
        let mut used = 0;
        loop {
            // Read directly into the next free slice. Even non-aligned
            // short frames cannot exceed the negotiated frame bound.
            let n = profile::time("frame_read", || {
                wire::read_frame_into(&mut peer.tls, &mut buf[used..used + FRAME])
            })?;
            if n == 0 {
                break;
            }
            left = left.checked_sub(n as u64).ok_or(Error::Protocol)?;
            used += n;
            if buf.len() - used < FRAME || left == 0 {
                sink(&buf[..used])?;
                used = 0;
            }
        }
        let trailer = wire::response(&mut peer.tls, peer.seq)?;
        if left != 0 {
            return Err(Error::Verification);
        }
        blake3::Hash::from_hex(trailer["digest"].as_str().ok_or(Error::Protocol)?)
            .map_err(|_| Error::Protocol)
    }
}

const BATCH: usize = 64;
#[derive(Serialize, Deserialize)]
pub(super) struct Batch {
    pub names: Vec<String>,
    pub more: bool,
    pub previous: String,
    pub digest: String,
}

// Stateless resumption trades repeated reads of directory entries for a bounded
// cursor. Compare the ordered prefix as well as the directory version.
fn listing(dir: &File, offset: u32) -> Result<Batch> {
    let _scope = profile::span("enumerate");
    if offset > 250000 || !dir.metadata()?.is_dir() {
        return Err(Error::Limit);
    }
    let mut names = Vec::with_capacity(BATCH);
    let mut hash = blake3::Hasher::new();
    let mut previous = hash.finalize().to_hex().to_string();
    let mut seen = 0;
    let mut more = false;
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if matches!(name, b"." | b"..") {
            continue;
        }
        if names.len() == BATCH {
            more = true;
            break;
        }
        if seen == offset {
            previous = hash.finalize().to_hex().to_string()
        }
        if seen >= offset {
            names.push(
                std::str::from_utf8(name)
                    .map_err(|_| Error::Unsupported)?
                    .to_owned(),
            )
        }
        hash.update(name);
        hash.update(&[0]);
        seen += 1;
    }
    if seen < offset {
        return Err(Error::Changed);
    }
    if seen == offset {
        previous = hash.finalize().to_hex().to_string()
    }
    Ok(Batch {
        names,
        more,
        previous,
        digest: hash.finalize().to_hex().to_string(),
    })
}

// This extension is only used after a capability check. The original range
// operation remains available on both sides for Phase 3 compatibility.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SmallFiles {
    share: ShareId,
    controller: Option<String>,
    entries: Vec<(String, u64, String)>,
}

impl Engine {
    pub(crate) fn serve_small(
        &self,
        tls: &mut Incoming,
        seq: u32,
        peer: (&str, &str),
        request: SmallFiles,
    ) -> Result<()> {
        let _scope = profile::span("small_request");
        let entries = &request.entries;
        if entries.is_empty()
            || entries.len() > group::MAX_FILES
            || entries.iter().any(|e| e.1 > FRAME as u64)
            || entries.iter().map(|e| e.1).sum::<u64>() > group::MAX_BYTES
        {
            return wire::reply(tls, seq, Err(Error::Limit));
        }
        wire::reply(&mut *tls, seq, Ok(json!(entries.len())))?;
        let mut sent = 0_i64;
        let result = (|| {
            let mut digests = Vec::with_capacity(entries.len());
            let mut buf = vec![0; FRAME];
            for (path, size, version) in entries {
                let q = Query {
                    share: request.share,
                    path: path.clone(),
                    controller: request.controller.clone(),
                    range: None,
                    page: None,
                };
                let grant = self.source_grant(peer, &q)?;
                let mut file = open(self, &q)?;
                let before = info(&file, &grant)?;
                if before.directory || before.version != *version || before.size != *size {
                    return Err(Error::Changed);
                }
                let bytes = &mut buf[..*size as usize];
                profile::time("source_read", || file.read_exact(bytes))
                    .map_err(|_| Error::Changed)?;
                let digest = profile::time("source_hash", || blake3::hash(bytes));
                if info(&file, &grant)? != before || info(&open(self, &q)?, &grant)? != before {
                    return Err(Error::Changed);
                }
                if self.source_grant(peer, &q)? != grant {
                    return Err(Error::Denied);
                }
                if !bytes.is_empty() {
                    profile::time("frame_write", || wire::frame(&mut *tls, bytes, FRAME))?;
                    sent += *size as i64;
                    if self.test_store
                        && digests.is_empty()
                        && std::env::var("ORBIT_TEST_BATCH_HOLD").as_deref() == Ok("sending")
                    {
                        eprintln!("ORBIT_HOLD sending");
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
                digests.push(digest.to_hex().to_string());
            }
            Ok(json!(digests))
        })();
        if sent > 0 {
            profile::time("traffic_commit", || {
                self.conn.execute("UPDATE traffic SET sent=sent+?", [sent])
            })?;
        }
        wire::frame(&mut *tls, &[], FRAME)?;
        wire::reply(tls, seq, result)
    }
}

impl Origin<'_> {
    pub(super) fn can_group(&mut self) -> Result<bool> {
        Ok(self.job.spec.source.is_none() || self.session()?.small_files)
    }

    pub(super) fn read_group(
        &mut self,
        files: &[(&str, &Info)],
        mut sink: impl FnMut(usize, &[u8]) -> Result<()>,
    ) -> Result<Vec<blake3::Hash>> {
        let _scope = profile::span("small_read");
        let q = self.query("", None);
        let request = SmallFiles {
            share: q.share,
            controller: q.controller,
            entries: files
                .iter()
                .map(|(name, info)| (name.to_string(), info.size, info.version.clone()))
                .collect(),
        };
        // Long or heavily escaped paths fall back to independent ranges.
        if self.job.spec.source.is_none() || encode(&request)?.len() + 256 > wire::MAX_REQUEST {
            let mut hashes = Vec::with_capacity(files.len());
            for (i, (path, descriptor)) in files.iter().enumerate() {
                hashes.push(if descriptor.size == 0 {
                    blake3::hash(&[])
                } else {
                    self.read(path, descriptor, 0, descriptor.size, |bytes| sink(i, bytes))?
                });
            }
            return Ok(hashes);
        }
        if self.scratch.is_empty() {
            self.scratch.resize(FRAME, 0);
        }
        let (remote, buf) = self.connection()?;
        if remote.call(Request::SmallFiles { request })? != files.len() {
            return Err(Error::Protocol);
        }
        let mut index = 0;
        loop {
            let n = profile::time("frame_read", || {
                wire::read_frame_into(&mut remote.tls, &mut buf[..FRAME])
            })?;
            if n == 0 {
                break;
            }
            while files.get(index).is_some_and(|entry| entry.1.size == 0) {
                index += 1
            }
            if files
                .get(index)
                .is_none_or(|entry| entry.1.size != n as u64)
            {
                return Err(Error::Protocol);
            }
            sink(index, &buf[..n])?;
            index += 1;
        }
        let trailer = wire::response(&mut remote.tls, remote.seq)?;
        let hashes = trailer.as_array().ok_or(Error::Protocol)?;
        if hashes.len() != files.len() || files[index..].iter().any(|entry| entry.1.size != 0) {
            return Err(Error::Verification);
        }
        hashes
            .iter()
            .map(|v| {
                blake3::Hash::from_hex(v.as_str().ok_or(Error::Protocol)?)
                    .map_err(|_| Error::Protocol)
            })
            .collect()
    }
}
