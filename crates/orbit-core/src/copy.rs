//! Single-file prototype. Only publish a verified, synced staging file with no replacement.
use crate::{Engine, Error, Result, ShareId, fs};
use rustix::fs::{self as sys, AtFlags, RenameFlags};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{Read, Seek, Write},
    ops::ControlFlow,
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

const BUFFER_SIZE: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyPhase {
    Copying,
    Verifying,
}
#[derive(Clone, Copy, Debug)]
pub struct CopyProgress {
    pub phase: CopyPhase,
    pub bytes: u64,
    pub total: u64,
}
#[derive(Debug, Serialize)]
pub struct Receipt {
    pub bytes: u64,
    pub blake3: String,
}

#[derive(PartialEq, Serialize)]
pub(crate) struct Snapshot {
    id: String,
    pub(crate) len: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}
impl Snapshot {
    pub(crate) fn of(file: &File) -> Result<Self> {
        let m = file.metadata()?;
        Ok(Self {
            id: fs::binding(file)?,
            len: m.len(),
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }
}

/// Staging is in Orbit's private directory, outside every authorized share.
pub(crate) struct Staged<'a> {
    dir: &'a File,
    name: OsString,
    pub(crate) file: File,
    published: bool,
}

impl<'a> Staged<'a> {
    pub(crate) fn new(dir: &'a File) -> Result<Self> {
        let name = OsString::from(format!("{}.part", Uuid::new_v4()));
        let file = fs::create(dir, &name)?;
        Ok(Self {
            dir,
            name,
            file,
            published: false,
        })
    }
    pub(crate) fn publish(mut self, parent: &File, leaf: &OsStr) -> Result<()> {
        if fs::binding(&fs::regular(self.dir, &self.name)?)? != fs::binding(&self.file)? {
            return Err(Error::Verification);
        }
        sys::renameat_with(self.dir, &self.name, parent, leaf, RenameFlags::NOREPLACE)?;
        self.published = true;
        parent
            .sync_all()
            .and_then(|()| self.dir.sync_all())
            .map_err(|_| Error::Published)
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.published
            && let Ok(current) = fs::regular(self.dir, &self.name)
            && let (Ok(a), Ok(b)) = (fs::binding(&current), fs::binding(&self.file))
            && a == b
        {
            // Only this operation's own unpublished scratch file is eligible for cleanup.
            let _ = sys::unlinkat(self.dir, &self.name, AtFlags::empty());
        }
    }
}

fn stream(
    input: &mut File,
    mut output: impl Write,
    total: u64,
    phase: CopyPhase,
    observer: &mut impl FnMut(CopyProgress) -> ControlFlow<()>,
) -> Result<blake3::Hash> {
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut digest = blake3::Hasher::new();
    let mut bytes = 0;
    loop {
        if observer(CopyProgress {
            phase,
            bytes,
            total,
        })
        .is_break()
        {
            return Err(Error::Cancelled);
        }
        if bytes == total {
            break;
        }
        let count = (total - bytes).min(BUFFER_SIZE as u64) as usize;
        let n = input.read(&mut buffer[..count])?;
        if n == 0 {
            return Err(Error::Changed);
        }
        output.write_all(&buffer[..n])?;
        digest.update(&buffer[..n]);
        bytes += n as u64;
    }
    Ok(digest.finalize())
}

impl Engine {
    /// A callback may cancel before publication in either phase. No operation removes the source.
    pub fn copy(
        &self,
        source: ShareId,
        from: &Path,
        destination: ShareId,
        to: &Path,
        mut observer: impl FnMut(CopyProgress) -> ControlFlow<()>,
    ) -> Result<Receipt> {
        let src = fs::components(from)?;
        let (src_name, src_dirs) = src.split_last().ok_or(Error::InvalidPath)?;
        let dst = fs::components(to)?;
        let (dst_name, dst_dirs) = dst.split_last().ok_or(Error::InvalidPath)?;
        let open_source =
            || fs::regular(&fs::descend(self.root(source, false)?, src_dirs)?, src_name);
        let open_destination = || fs::descend(self.root(destination, true)?, dst_dirs);
        let mut input = open_source()?;
        let before = Snapshot::of(&input)?;
        let target = open_destination()?;
        match sys::statat(&target, *dst_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(Error::Conflict),
            Err(rustix::io::Errno::NOENT) => (),
            Err(e) => return Err(e.into()),
        }
        let space = sys::fstatvfs(&target)?;
        if space.f_bavail.saturating_mul(space.f_frsize) < before.len {
            return Err(Error::Io(std::io::ErrorKind::StorageFull));
        }
        let mut staged = Staged::new(&self.staging)?;
        let hash = stream(
            &mut input,
            &mut staged.file,
            before.len,
            CopyPhase::Copying,
            &mut observer,
        )?;
        staged.file.sync_all()?;
        staged.file.rewind()?;
        let written = Snapshot::of(&staged.file)?;
        let verified = stream(
            &mut staged.file,
            std::io::sink(),
            before.len,
            CopyPhase::Verifying,
            &mut observer,
        )?;
        if hash != verified || written.len != before.len || written != Snapshot::of(&staged.file)? {
            return Err(Error::Verification);
        }
        // Exclude concurrent catalog revocations from the final check through rename.
        let _publication = self.writer()?;
        if before != Snapshot::of(&input)?
            || before != Snapshot::of(&open_source()?)?
            || fs::binding(&target)? != fs::binding(&open_destination()?)?
        {
            return Err(Error::Changed);
        }
        staged.publish(&target, dst_name)?;
        Ok(Receipt {
            bytes: before.len,
            blake3: hash.to_hex().to_string(),
        })
    }
}
