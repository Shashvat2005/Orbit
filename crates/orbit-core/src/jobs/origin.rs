use super::*;
use crate::copy::Snapshot;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
};

pub(super) const FRAME: usize = 64 * 1024;

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Info {
    pub version: String,
    pub size: u64,
    pub modified: i64,
}

pub(super) struct Origin<'a> {
    e: &'a Engine,
    job: &'a Job,
}

fn info(file: &File) -> Result<Info> {
    let snap = Snapshot::of(file)?;
    let version = blake3::hash(encode(&snap)?.as_bytes()).to_hex().to_string();
    Ok(Info {
        version,
        size: snap.len,
        modified: file.metadata()?.mtime(),
    })
}

impl<'a> Origin<'a> {
    pub fn new(e: &'a Engine, job: &'a Job) -> Result<Self> {
        if job.spec.source.is_some() {
            return Err(Error::Unsupported);
        }
        Ok(Self { e, job })
    }
    fn open(&self, src: &str) -> Result<File> {
        let parts = fs::components(Path::new(src))?;
        let (name, dirs) = parts.split_last().ok_or(Error::Unsupported)?;
        fs::regular(
            &fs::descend(self.e.root(self.job.spec.from_share, false)?, dirs)?,
            name,
        )
    }
    pub fn inspect(&mut self, src: &str) -> Result<Info> {
        info(&self.open(src)?)
    }

    pub fn read(
        &mut self,
        src: &str,
        before: &Info,
        offset: u64,
        count: u64,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<blake3::Hash> {
        let mut file = self.open(src)?;
        if info(&file)? != *before {
            return Err(Error::Changed);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut left = count;
        let mut buf = vec![0; FRAME];
        let mut digest = blake3::Hasher::new();
        while left > 0 {
            let n = left.min(FRAME as u64) as usize;
            file.read_exact(&mut buf[..n]).map_err(|_| Error::Changed)?;
            digest.update(&buf[..n]);
            sink(&buf[..n])?;
            left -= n as u64;
        }
        if info(&file)? != *before {
            return Err(Error::Changed);
        }
        Ok(digest.finalize())
    }
}
