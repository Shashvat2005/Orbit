//! Resolve exactly one component per syscall. No path-based reopens below a share.
use crate::{Error, Result};
use rustix::fs::{self, Mode, OFlags};
use std::{ffi::OsStr, fs::File, os::unix::ffi::OsStrExt, os::unix::fs::MetadataExt, path::Path};

pub(crate) fn binding(file: &File) -> Result<String> {
    let m = file.metadata()?;
    Ok(format!("{}:{}", m.dev(), m.ino()))
}

pub(crate) fn components(path: &Path) -> Result<Vec<&OsStr>> {
    let raw = path.as_os_str().as_bytes();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if raw.len() > 4096 {
        return Err(Error::Limit);
    }
    let mut names = Vec::new();
    for part in raw.split(|b| *b == b'/') {
        if matches!(part, b"" | b"." | b"..") || part.contains(&0) || part.contains(&b'\\') {
            return Err(Error::InvalidPath);
        }
        if part.len() > 255 || names.len() >= 128 {
            return Err(Error::Limit);
        }
        names.push(OsStr::from_bytes(part));
    }
    Ok(names)
}

fn flags() -> OFlags {
    OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
}

pub(crate) fn child(parent: &File, name: impl AsRef<OsStr>) -> Result<File> {
    let fd = fs::openat(
        parent,
        name.as_ref(),
        flags() | OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    if file.metadata()?.dev() != parent.metadata()?.dev() {
        return Err(Error::Denied);
    }
    Ok(file)
}

pub(crate) fn descend(mut dir: File, names: &[&OsStr]) -> Result<File> {
    for name in names {
        dir = child(&dir, name)?;
    }
    Ok(dir)
}

pub(crate) fn create_dir(parent: &File, name: &str) -> Result<File> {
    fs::mkdirat(parent, name, Mode::RWXU)?;
    child(parent, name)
}

pub(crate) fn create(parent: &File, name: &OsStr) -> Result<File> {
    Ok(fs::openat(
        parent,
        name,
        flags() | OFlags::CREATE | OFlags::EXCL | OFlags::RDWR,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

pub(crate) fn regular(parent: &File, name: &OsStr) -> Result<File> {
    open_regular(parent, name, OFlags::RDONLY)
}
pub(crate) fn writable_stage(parent: &File, name: &OsStr) -> Result<File> {
    open_regular(parent, name, OFlags::RDWR)
}
fn open_regular(parent: &File, name: &OsStr, access: OFlags) -> Result<File> {
    use rustix::fs::{AtFlags, FileType};
    let stat = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(Error::Denied);
    }
    let file = File::from(fs::openat(parent, name, flags() | access, Mode::empty())?);
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.dev() != parent.metadata()?.dev()
        || m.ino() != stat.st_ino
    {
        return Err(Error::Denied);
    }
    Ok(file)
}
