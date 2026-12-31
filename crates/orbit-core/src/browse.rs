use crate::{Engine, EntryKind, Error, FileMetadata, Result, ShareId, fs};
use rustix::fs::{AtFlags, Dir, FileType, statat};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::Path,
};

pub const MAX_PAGE: usize = 512;
const MAX_SKIP: usize = 100_000;

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    /// Exact native bytes, including when the display string is lossy.
    pub name_bytes: Vec<u8>,
    #[serde(flatten)]
    pub details: EntryDetails,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum EntryDetails {
    Available { metadata: FileMetadata },
    Inaccessible { error: String },
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next_offset: Option<usize>,
}

pub struct Directory<'a> {
    engine: &'a Engine,
    share: ShareId,
    parent: File,
    stream: Dir,
    offset: usize,
    pending: Option<OsString>,
}

fn metadata(parent: &File, name: &OsStr) -> Result<FileMetadata> {
    let stat = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Directory,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    Ok(FileMetadata {
        kind,
        bytes: stat.st_size.max(0) as u64,
        modified_unix_seconds: stat.st_mtime,
        read_only: stat.st_mode & 0o222 == 0,
    })
}

impl Directory<'_> {
    fn next_name(&mut self) -> Result<Option<OsString>> {
        if let Some(name) = self.pending.take() {
            return Ok(Some(name));
        }
        for entry in self.stream.by_ref() {
            let entry = entry?;
            let raw = entry.file_name().to_bytes();
            if !matches!(raw, b"." | b"..") {
                return Ok(Some(OsString::from_vec(raw.to_vec())));
            }
        }
        Ok(None)
    }

    /// Continue a live stream without rescanning earlier pages. Order is filesystem-defined.
    pub fn page(&mut self, limit: usize) -> Result<Page> {
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(Error::Limit);
        }
        self.engine.root(self.share, false)?;
        let mut entries = Vec::with_capacity(limit);
        while entries.len() < limit {
            let Some(name) = self.next_name()? else { break };
            let details = match metadata(&self.parent, &name) {
                Ok(metadata) => EntryDetails::Available { metadata },
                Err(e) => EntryDetails::Inaccessible {
                    error: e.to_string(),
                },
            };
            entries.push(Entry {
                name: name.to_string_lossy().into_owned(),
                name_bytes: name.as_bytes().to_vec(),
                details,
            });
            self.offset += 1;
        }
        self.pending = self.next_name()?;
        Ok(Page {
            entries,
            next_offset: self.pending.as_ref().map(|_| self.offset),
        })
    }
}

impl Engine {
    pub fn directory(&self, share: ShareId, path: &Path) -> Result<Directory<'_>> {
        let parent = fs::descend(self.root(share, false)?, &fs::components(path)?)?;
        let stream = Dir::read_from(&parent)?;
        Ok(Directory {
            engine: self,
            share,
            parent,
            stream,
            offset: 0,
            pending: None,
        })
    }

    /// Bounded stateless CLI convenience. Use directory() for sustained iteration.
    pub fn browse(&self, share: ShareId, path: &Path, offset: usize, limit: usize) -> Result<Page> {
        if offset > MAX_SKIP || !(1..=MAX_PAGE).contains(&limit) {
            return Err(Error::Limit);
        }
        let mut dir = self.directory(share, path)?;
        for _ in 0..offset {
            if dir.next_name()?.is_none() {
                break;
            }
            dir.offset += 1;
        }
        dir.page(limit)
    }

    pub fn metadata(&self, share: ShareId, path: &Path) -> Result<FileMetadata> {
        let names = fs::components(path)?;
        let (name, parents) = names.split_last().ok_or(Error::InvalidPath)?;
        metadata(&fs::descend(self.root(share, false)?, parents)?, name)
    }
}
