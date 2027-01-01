//! Headless sandbox storage and explicitly started, authenticated peer sessions.
mod domain;
pub mod mounts;
pub use domain::*;

#[cfg(unix)]
mod browse;
#[cfg(unix)]
mod db;
#[cfg(unix)]
mod fs;
#[cfg(unix)]
mod registry;

#[cfg(unix)]
pub use browse::{Directory, Entry, EntryDetails, MAX_PAGE, Page};
#[cfg(unix)]
pub use registry::Engine;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod copy;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use copy::{CopyPhase, CopyProgress, Receipt};

#[cfg(unix)]
mod credentials;
#[cfg(unix)]
mod identity;
#[cfg(unix)]
pub use identity::DeviceInfo;

#[cfg(unix)]
mod trust;
#[cfg(unix)]
pub use trust::{Card, Peer, Pending, Permission};
#[cfg(unix)]
mod node;
#[cfg(unix)]
mod transport;
#[cfg(unix)]
mod wire;
#[cfg(unix)]
pub use node::{NodeStatus, Remote};
pub mod discovery;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod remote;

#[cfg(unix)]
mod jobs;
#[cfg(unix)]
pub use jobs::{
    CatalogPage, Conflict, ContentLookup, HistoryQuery, TransferCommand, TransferSpec,
    VerifySelection,
};
