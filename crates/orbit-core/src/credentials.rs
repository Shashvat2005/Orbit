//! Private credential persistence adapters. The test adapter is restricted to
//! generated temporary profiles and operates relative to an already-open state directory.
use crate::{Error, Result};
use std::fs::File;
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_KEY_BYTES: usize = 4096;
#[cfg(target_os = "macos")]
const SERVICE: &str = "com.orbit.file-system.device-identity.v1";

pub(crate) trait CredentialStore {
    fn insert(&self, id: Uuid, key: &[u8]) -> Result<()>;
    fn load(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>>;
}

#[cfg(target_os = "macos")]
pub(crate) struct Keychain;

#[cfg(not(target_os = "macos"))]
pub(crate) struct Keychain;

fn valid_key(key: &[u8]) -> bool {
    (1..=MAX_KEY_BYTES).contains(&key.len())
}

#[cfg(target_os = "macos")]
impl CredentialStore for Keychain {
    fn insert(&self, id: Uuid, key: &[u8]) -> Result<()> {
        use core_foundation::data::CFData;
        use security_framework::item::{ItemAddOptions, ItemAddValue, ItemClass};
        if !valid_key(key) {
            return Err(Error::Credential);
        }
        // SecItemAdd is atomic and never updates an existing item. UUID account
        // names isolate credentials by profile and naturally change on reset.
        let mut item = ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: CFData::from_buffer(key),
        });
        item.set_service(SERVICE).set_account_name(id.to_string());
        item.add().map_err(|_| Error::Credential)
    }

    fn load(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        let key = security_framework::passwords::generic_password(
            security_framework::passwords::PasswordOptions::new_generic_password(
                SERVICE,
                &id.to_string(),
            ),
        )
        .map_err(|_| Error::Credential)?;
        if !valid_key(&key) {
            return Err(Error::Credential);
        }
        Ok(Zeroizing::new(key))
    }
}

#[cfg(not(target_os = "macos"))]
impl CredentialStore for Keychain {
    fn insert(&self, _id: Uuid, _key: &[u8]) -> Result<()> {
        Err(Error::Unsupported)
    }

    fn load(&self, _id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        Err(Error::Unsupported)
    }
}

/// Ephemeral file-backed credentials for tests only.
pub(crate) struct TestStore<'a>(pub &'a File);

#[cfg(unix)]
impl TestStore<'_> {
    fn directory(&self) -> Result<File> {
        use std::os::unix::fs::MetadataExt;
        let dir = match crate::fs::child(self.0, "credentials") {
            Ok(dir) => dir,
            Err(_) => {
                crate::fs::create_dir(self.0, "credentials").map_err(|_| Error::Credential)?
            }
        };
        let metadata = dir.metadata().map_err(|_| Error::Credential)?;
        let uid = rustix::process::getuid().as_raw();
        if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
            return Err(Error::Credential);
        }
        Ok(dir)
    }

    fn name(id: Uuid) -> std::ffi::OsString {
        format!("{id}.pk8").into()
    }

    fn check_file(file: &File, parent: &File) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(|_| Error::Credential)?;
        let parent_metadata = parent.metadata().map_err(|_| Error::Credential)?;
        if !metadata.is_file()
            || metadata.uid() != rustix::process::getuid().as_raw()
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
            || metadata.dev() != parent_metadata.dev()
        {
            return Err(Error::Credential);
        }
        Ok(())
    }
}

#[cfg(unix)]
impl CredentialStore for TestStore<'_> {
    fn insert(&self, id: Uuid, key: &[u8]) -> Result<()> {
        use std::io::Write;
        if !valid_key(key) {
            return Err(Error::Credential);
        }
        let dir = self.directory()?;
        let file = crate::fs::create(&dir, &Self::name(id)).map_err(|_| Error::Credential)?;
        Self::check_file(&file, &dir)?;
        let mut file = file;
        file.write_all(key).map_err(|_| Error::Credential)?;
        file.sync_all().map_err(|_| Error::Credential)
    }

    fn load(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        use std::io::Read;
        let dir = self.directory()?;
        let file = crate::fs::regular(&dir, &Self::name(id)).map_err(|_| Error::Credential)?;
        Self::check_file(&file, &dir)?;
        let mut key = Zeroizing::new(Vec::with_capacity(MAX_KEY_BYTES));
        file.take((MAX_KEY_BYTES + 1) as u64)
            .read_to_end(&mut key)
            .map_err(|_| Error::Credential)?;
        if !valid_key(&key) {
            return Err(Error::Credential);
        }
        Ok(key)
    }
}
