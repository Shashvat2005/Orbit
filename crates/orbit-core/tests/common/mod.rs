use orbit_core::{Access, Engine, ShareId, VolumeId};
use std::path::PathBuf;
use tempfile::TempDir;

pub struct Lab {
    pub engine: Engine,
    pub home: TempDir,
    pub volume: VolumeId,
    pub share: ShareId,
    pub files: PathBuf,
}

impl Lab {
    pub fn new(access: Access) -> Self {
        let home = tempfile::tempdir().expect("temporary home");
        let mut engine = Engine::open(home.path()).expect("open");
        let volume = engine.register("alpha", false).expect("register").id;
        let share = engine.grant(volume, access).expect("share").id;
        let files = home.path().join(".orbit-dev/slots/alpha/files");
        Self {
            engine,
            home,
            volume,
            share,
            files,
        }
    }
}
