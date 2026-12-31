use std::path::PathBuf;

/// A mounted filesystem summary that does not expose its backing device or source.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Mount {
    #[serde(serialize_with = "serialize_mount_path")]
    pub mount_path: PathBuf,
    pub filesystem: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub read_only: bool,
    pub local: bool,
}

fn serialize_mount_path<S>(
    path: &std::path::Path,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&path.to_string_lossy())
}

impl Mount {
    pub fn capabilities(&self) -> crate::StorageCapabilities {
        crate::StorageCapabilities {
            read_only: self.read_only,
            local: self.local,
        }
    }
}

/// Supplies a bounded snapshot of mounted filesystems.
pub trait MountProvider {
    fn mounts(&self) -> crate::Result<Vec<Mount>>;
}

/// Reads the current mounted filesystem table using `getfsstat` on macOS.
pub struct SystemMounts;

/// In-memory mount provider for callers and tests that need a fixed snapshot.
pub struct SimulatedMounts(pub Vec<Mount>);

impl MountProvider for SimulatedMounts {
    fn mounts(&self) -> crate::Result<Vec<Mount>> {
        Ok(self.0.clone())
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
impl MountProvider for SystemMounts {
    fn mounts(&self) -> crate::Result<Vec<Mount>> {
        const MAX_MOUNTS: usize = 1024;

        // SAFETY: A null pointer with a zero byte count is the documented count-only
        // form of getfsstat. MNT_NOWAIT avoids waiting for filesystem I/O.
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if count < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let count = count as usize;
        if count > MAX_MOUNTS {
            return Err(crate::Error::Limit);
        }

        // A fixed-capacity buffer keeps the kernel copy bounded even if the mount
        // table changes between the count query and the snapshot query.
        // SAFETY: libc::statfs is a C struct whose fields are integer values and
        // fixed-size byte arrays; an all-zero value is a valid initial buffer.
        let mut entries = vec![unsafe { std::mem::zeroed::<libc::statfs>() }; MAX_MOUNTS];
        let byte_len = std::mem::size_of_val(entries.as_slice());
        let byte_len = std::os::raw::c_int::try_from(byte_len).map_err(|_| crate::Error::Limit)?;

        // SAFETY: entries points to byte_len writable bytes, aligned for statfs.
        // getfsstat writes no more than the supplied capacity. MNT_NOWAIT avoids
        // waiting on mounted filesystems.
        let written = unsafe { libc::getfsstat(entries.as_mut_ptr(), byte_len, libc::MNT_NOWAIT) };
        if written < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let written = written as usize;
        // A full buffer may mean the table grew during the snapshot and was
        // truncated, so report the cap instead of returning an incomplete list.
        if written >= MAX_MOUNTS {
            return Err(crate::Error::Limit);
        }

        use std::os::unix::ffi::OsStringExt;
        Ok(entries[..written]
            .iter()
            .map(|entry| {
                let mount_path =
                    PathBuf::from(std::ffi::OsString::from_vec(c_bytes(&entry.f_mntonname)));
                let filesystem =
                    String::from_utf8_lossy(&c_bytes(&entry.f_fstypename)).into_owned();
                let block_size = (entry.f_bsize as i64).max(0) as u64;
                let blocks = (entry.f_blocks as i64).max(0) as u64;
                let available_blocks = (entry.f_bavail as i64).max(0) as u64;
                Mount {
                    mount_path,
                    filesystem,
                    total_bytes: blocks.saturating_mul(block_size),
                    available_bytes: available_blocks.saturating_mul(block_size),
                    read_only: entry.f_flags & libc::MNT_RDONLY as u32 != 0,
                    local: entry.f_flags & libc::MNT_LOCAL as u32 != 0,
                }
            })
            .collect())
    }
}

#[cfg(target_os = "macos")]
fn c_bytes(buffer: &[libc::c_char]) -> Vec<u8> {
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    buffer[..end].iter().map(|byte| *byte as u8).collect()
}

#[cfg(not(target_os = "macos"))]
impl MountProvider for SystemMounts {
    fn mounts(&self) -> crate::Result<Vec<Mount>> {
        Err(crate::Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::{Mount, MountProvider, SimulatedMounts, SystemMounts};
    use std::path::PathBuf;

    #[test]
    fn simulated_provider_returns_a_snapshot_copy() {
        let provider = SimulatedMounts(vec![Mount {
            mount_path: PathBuf::from("/Volumes/demo"),
            filesystem: "apfs".into(),
            total_bytes: 100,
            available_bytes: 40,
            read_only: false,
            local: true,
        }]);

        let snapshot = provider.mounts().expect("snapshot");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].mount_path, PathBuf::from("/Volumes/demo"));
        assert_eq!(snapshot[0].total_bytes, 100);
        assert!(snapshot[0].local);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_snapshot_includes_root() {
        let mounts = SystemMounts.mounts().expect("mount snapshot");
        let root = mounts
            .iter()
            .find(|m| m.mount_path == std::path::Path::new("/"))
            .expect("root filesystem");
        assert!(root.total_bytes > 0 && root.available_bytes <= root.total_bytes);
        assert!(root.capabilities().local && !root.filesystem.is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn system_provider_is_unsupported_off_macos() {
        assert!(matches!(
            SystemMounts.mounts(),
            Err(crate::Error::Unsupported)
        ));
    }
}
