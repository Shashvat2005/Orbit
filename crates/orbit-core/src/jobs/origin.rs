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
#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Info {
    pub version: String,
    pub size: u64,
    pub modified: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    share: ShareId,
    path: String,
    controller: Option<String>,
    range: Option<Range>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    offset: u64,
    count: u64,
    version: String,
}

fn open(e: &Engine, q: &Query) -> Result<File> {
    let parts = fs::components(Path::new(&q.path))?;
    let (name, dirs) = parts.split_last().ok_or(Error::Unsupported)?;
    fs::regular(&fs::descend(e.root(q.share, false)?, dirs)?, name)
}

fn info(file: &File, grant: &str) -> Result<Info> {
    let snap = Snapshot::of(file)?;
    let version = blake3::hash(encode(&(&snap, grant))?.as_bytes())
        .to_hex()
        .to_string();
    Ok(Info {
        version,
        size: snap.len,
        modified: file.metadata()?.mtime(),
    })
}

fn stream(
    mut file: File,
    grant: &str,
    range: &Range,
    mut sink: impl FnMut(&[u8]) -> Result<()>,
) -> Result<blake3::Hash> {
    let before = info(&file, grant)?;
    if before.version != range.version {
        return Err(Error::Changed);
    }
    if range.count == 0
        || range.count > 16 * 1024 * 1024
        || range
            .offset
            .checked_add(range.count)
            .is_none_or(|n| n > before.size)
    {
        return Err(Error::Limit);
    }
    file.seek(SeekFrom::Start(range.offset))?;
    let mut left = range.count;
    let mut buf = vec![0; FRAME];
    let mut digest = blake3::Hasher::new();
    while left > 0 {
        let n = left.min(FRAME as u64) as usize;
        file.read_exact(&mut buf[..n]).map_err(|_| Error::Changed)?;
        digest.update(&buf[..n]);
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
        let Some(range) = &q.range else {
            return wire::reply(tls, seq, Ok(json!(descriptor)));
        };
        wire::reply(&mut *tls, seq, Ok(json!({"count":range.count})))?;
        let mut sent = 0_i64;
        let result = stream(file, &grant, range, |data| {
            if self.source_grant(peer, &q)? != grant {
                return Err(Error::Denied);
            }
            wire::frame(&mut *tls, data, FRAME)?;
            sent += data.len() as i64;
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
        self.conn
            .execute("UPDATE traffic SET sent=sent+?", [sent])?;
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
}

impl<'a> Origin<'a> {
    pub fn new(e: &'a Engine, job: &'a Job) -> Result<Self> {
        Ok(Self {
            e,
            job,
            session: None,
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
        }
    }
    fn session(&mut self) -> Result<&mut Remote<'a>> {
        if self.session.as_ref().is_none_or(|(remote, opened)| {
            remote.seq >= 250 || opened.elapsed() > Duration::from_secs(90)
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
            self.session = Some((
                self.e
                    .remote(peer, addr.parse().map_err(|_| Error::Schema)?, lan)?,
                Instant::now(),
            ));
        }
        self.session
            .as_mut()
            .map(|s| &mut s.0)
            .ok_or(Error::Network)
    }
    pub fn inspect(&mut self, src: &str) -> Result<Info> {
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

    pub fn read(
        &mut self,
        src: &str,
        before: &Info,
        offset: u64,
        count: u64,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<blake3::Hash> {
        let range = Range {
            offset,
            count,
            version: before.version.clone(),
        };
        if self.job.spec.source.is_none() {
            return stream(open(self.e, &self.query(src, None))?, "", &range, sink);
        }
        let query = self.query(src, Some(range));
        let peer = self.session()?;
        let header = peer.call(Request::Source { query })?;
        if header["count"] != count {
            return Err(Error::Protocol);
        }
        let mut left = count;
        loop {
            let block = wire::read_frame(&mut peer.tls, FRAME)?;
            if block.is_empty() {
                break;
            }
            left = left
                .checked_sub(block.len() as u64)
                .ok_or(Error::Protocol)?;
            sink(&block)?;
        }
        let trailer = wire::response(&mut peer.tls, peer.seq)?;
        if left != 0 {
            return Err(Error::Verification);
        }
        blake3::Hash::from_hex(trailer["digest"].as_str().ok_or(Error::Protocol)?)
            .map_err(|_| Error::Protocol)
    }
}
