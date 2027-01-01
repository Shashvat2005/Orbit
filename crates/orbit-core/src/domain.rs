use serde::{Deserialize, Serialize};
use std::{fmt, io, str::FromStr};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;

macro_rules! identifier {
    ($ty:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $ty(pub(crate) Uuid);

        impl $ty {
            pub(crate) fn generate() -> Self {
                Self(Uuid::new_v4())
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $ty {
            type Err = Error;
            fn from_str(s: &str) -> Result<Self> {
                Uuid::parse_str(s).map(Self).map_err(|_| Error::InvalidId)
            }
        }
    };
}

identifier!(DeviceId);
identifier!(VolumeId);
identifier!(ShareId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Debug, Serialize)]
pub struct SharedRoot {
    pub id: ShareId,
    pub volume: VolumeId,
    pub access: Access,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentState {
    Mounted,
    Disconnected,
    Corrupt,
    Duplicate,
    Unrecognized,
    Inaccessible,
}

#[derive(Clone, Debug, Serialize)]
pub struct VolumeAttachment {
    pub id: VolumeId,
    pub name: String,
    pub slot: Option<String>,
    pub state: AttachmentState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct StorageCapabilities {
    pub read_only: bool,
    pub local: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Serialize)]
pub struct FileMetadata {
    pub kind: EntryKind,
    pub bytes: u64,
    pub modified_unix_seconds: i64,
    pub read_only: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("identity missing, inaccessible or mismatched, check the profile and credential store")]
    Credential,
    #[error("peer unreachable or TLS authentication failed")]
    Network,
    #[error("incompatible or invalid protocol message")]
    Protocol,
    #[error("invitation invalid, expired, cancelled or already used")]
    Invitation,
    #[error("operation is unavailable on this platform")]
    Unsupported,
    #[error("invalid identifier")]
    InvalidId,
    #[error("use a relative path with ordinary components inside the share")]
    InvalidPath,
    #[error("sandbox slots require 1–48 lowercase ASCII letters, digits, '-' or '_'")]
    InvalidSlot,
    #[error("size, count or pagination limit exceeded")]
    Limit,
    #[error("access denied or share unavailable")]
    Denied,
    #[error("volume or entry not found")]
    Missing,
    #[error("destination, share or registration already exists")]
    Conflict,
    #[error("duplicate portable identity, isolate the clone before proceeding")]
    Duplicate,
    #[error("volume unavailable or its local binding changed")]
    Unavailable,
    #[error("missing, invalid or unsupported volume marker")]
    Corrupt,
    #[error("copy cancelled before publication")]
    Cancelled,
    #[error("file content or identity changed during copy")]
    Changed,
    #[error("destination verification failed")]
    Verification,
    #[error("file published but directory sync failed, inspect before retrying")]
    Published,
    #[error("publication result pending durable catalog reconciliation")]
    PublicationPending,
    #[error("local database format is invalid or unsupported")]
    Schema,
    #[error("local database operation failed")]
    Database(#[from] rusqlite::Error),
    #[error("filesystem operation failed ({0:?})")]
    Io(io::ErrorKind),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::PermissionDenied => Self::Denied,
            io::ErrorKind::AlreadyExists => Self::Conflict,
            kind => Self::Io(kind),
        }
    }
}
#[cfg(unix)]
impl From<rustix::io::Errno> for Error {
    fn from(e: rustix::io::Errno) -> Self {
        match e {
            rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => Self::Denied,
            _ => io::Error::from(e).into(),
        }
    }
}
