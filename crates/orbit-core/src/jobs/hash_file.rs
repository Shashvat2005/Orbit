//! Bounded hashing for caller-selected files inside currently authorized shares.
use super::*;
use std::{
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const BUFFER_SIZE: usize = 256 * 1024;

pub(super) fn cancelled(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

pub(super) fn hash_open(
    file: &mut std::fs::File,
    stop: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<(blake3::Hash, u64)> {
    let expected = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; BUFFER_SIZE];
    let mut size = 0u64;
    loop {
        cancelled(stop)?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if size + read as u64 > expected {
            return Err(Error::Changed);
        }
        hasher.update(&buffer[..read]);
        size = size.checked_add(read as u64).ok_or(Error::Limit)?;
        progress(size);
    }
    if size != expected {
        return Err(Error::Changed);
    }
    Ok((hasher.finalize(), size))
}

pub(super) fn open_relative(
    e: &Engine,
    share: ShareId,
    path: &Path,
) -> Result<(std::fs::File, std::fs::File, std::ffi::OsString)> {
    let names = fs::components(path)?;
    let (leaf, dirs) = names.split_last().ok_or(Error::InvalidPath)?;
    let root = e.root(share, false)?;
    let parent = fs::descend(root, dirs)?;
    let file = fs::regular(&parent, leaf)?;
    Ok((file, parent, (*leaf).to_os_string()))
}

/// Hash one caller-selected file below a currently authorized share.
pub(super) fn hash_file(
    e: &Engine,
    share: ShareId,
    path: &Path,
    stop: &AtomicBool,
    progress: impl FnMut(u64),
) -> Result<(blake3::Hash, u64)> {
    let (mut file, parent, leaf) = open_relative(e, share, path)?;
    let before = crate::copy::Snapshot::of(&file)?;
    let result = hash_open(&mut file, stop, progress)?;
    let names = fs::components(path)?;
    let (_, dirs) = names.split_last().ok_or(Error::InvalidPath)?;
    let live_root = e.root(share, false)?;
    let live_parent = fs::descend(live_root, dirs).map_err(|_| Error::Changed)?;
    let reopened = fs::regular(&live_parent, &leaf).map_err(|_| Error::Changed)?;
    if before != crate::copy::Snapshot::of(&file)?
        || before != crate::copy::Snapshot::of(&reopened)?
        || fs::binding(&parent)? != fs::binding(&live_parent)?
    {
        return Err(Error::Changed);
    }
    Ok(result)
}
