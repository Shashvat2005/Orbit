use super::*;
use crate::Access;
use std::{fs as disk, io::Write, path::PathBuf, sync::atomic::AtomicBool};

struct Fixture {
    root: PathBuf,
    e: Engine,
    id: String,
    _home: tempfile::TempDir,
}
impl Fixture {
    fn new(bytes: &[u8]) -> Result<Self> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open(home.path())?;
        let volume = e.register("unit", false)?.id;
        let share = e.grant(volume, Access::ReadWrite)?.id;
        let root = home.path().join(".orbit-dev/slots/unit/files");
        disk::write(root.join("in"), bytes)?;
        let id = uuid("")?;
        let spec = TransferSpec {
            id: id.clone(),
            from_share: share,
            to_share: share,
            from: "in".into(),
            to: "out".into(),
            source: None,
            rate: 0,
            checkpoint: 256,
            policy: Conflict::Fail,
        };
        e.transfer(TransferCommand::Submit { spec })?;
        Ok(Self {
            e,
            root,
            id,
            _home: home,
        })
    }
    fn run(&self) -> Result<Value> {
        let _lease = self.e.exclusive()?;
        self.e.recover_jobs()?;
        assert!(self.e.execute_next(&AtomicBool::new(false))?);
        self.e.status(&self.id, None)
    }
    fn interrupt(&self, amount: usize) -> Result<PathBuf> {
        let name = uuid("")?;
        let mut stage = fs::create(&self.e.staging, name.as_ref())?;
        let bytes = &disk::read(self.root.join("in"))?[..amount];
        stage.write_all(bytes)?;
        stage.sync_all()?;
        let binding = format!("{name}/{}", fs::binding(&stage)?);
        self.e.conn.execute(
            "UPDATE transfer_items SET binding=?,offset=?,size=?,digest=?",
            params![
                binding,
                amount as i64,
                amount as i64,
                blake3::hash(bytes).to_hex().as_str()
            ],
        )?;
        self.e.conn.execute("UPDATE jobs SET state='running'", [])?;
        Ok(self._home.path().join(".orbit-dev/staging").join(name))
    }
}

#[test]
fn damaged_missing_short_ahead_and_unrecorded_stages() -> Result<()> {
    let bytes = vec![37; 600001];
    for fault in ["corrupt", "truncated", "missing", "ahead", "unrecorded"] {
        let lab = Fixture::new(&bytes)?;
        let stage = lab.interrupt(262144)?;
        match fault {
            "corrupt" => disk::write(stage, vec![0; 262144])?,
            "truncated" => disk::write(stage, b"tiny")?,
            "missing" => disk::remove_file(stage)?,
            "ahead" => disk::OpenOptions::new()
                .append(true)
                .open(stage)?
                .write_all(b"extra")?,
            _ => {
                lab.e
                    .conn
                    .execute("UPDATE transfer_items SET digest=NULL", [])?;
            }
        }
        let status = lab.run()?;
        assert_eq!(status["verified"], bytes.len(), "{fault}: {status}");
        assert_eq!(
            status["read_bytes"],
            if fault == "ahead" {
                bytes.len() - 262144
            } else {
                bytes.len()
            }
        );
        assert_eq!(disk::read(lab.root.join("out"))?, bytes);
    }
    Ok(())
}

#[test]
fn interrupted_rename_reconciles_without_copy_or_clobber() -> Result<()> {
    for replace in [false, true] {
        let lab = Fixture::new(b"sample")?;
        let stage = lab.interrupt(6)?;
        lab.e
            .conn
            .execute("UPDATE transfer_items SET state='publishing'", [])?;
        let target = lab.root.join("out");
        disk::rename(&stage, &target)?;
        disk::remove_file(lab.root.join("in"))?;
        if replace {
            disk::write(&target, b"attack")?
        }
        let s = lab.run()?;
        assert_eq!(s["state"], if replace { "failed" } else { "completed" });
        assert_eq!(s["read_bytes"], 0);
        assert_eq!(
            disk::read(target)?,
            if replace { b"attack" } else { b"sample" }
        );
    }
    Ok(())
}

#[test]
fn reservations_fail_without_allocating_or_publishing() -> Result<()> {
    let lab = Fixture::new(b"")?;
    lab.e.conn.execute("INSERT INTO jobs(id,spec,owner,actor,epoch,authority,source,destination,policy,state,reserved)
    SELECT 'reserve',spec,owner,actor,epoch,authority,source,'other',policy,'paused',9223372036854775807 FROM jobs",[])?;
    let status = lab.run()?;
    assert_eq!(status["state"], "waiting_storage");
    assert!(!lab.root.join("out").exists());
    lab.e.conn.execute("UPDATE jobs SET reserved=0,due=0", [])?;
    assert_eq!(lab.run()?["state"], "completed");
    assert_eq!(disk::metadata(lab.root.join("out"))?.len(), 0);
    Ok(())
}

#[test]
fn conflict_retry_preserves_original() -> Result<()> {
    let lab = Fixture::new(b"new")?;
    disk::write(lab.root.join("out"), b"old")?;
    assert_eq!(lab.run()?["state"], "failed");
    lab.e.transfer(TransferCommand::Control {
        id: lab.id.clone(),
        action: "retry".into(),
        request_id: String::new(),
        policy: Some(Conflict::KeepBoth),
    })?;
    assert_eq!(lab.run()?["verified"], 3);
    assert_eq!(disk::read(lab.root.join("out"))?, b"old");
    assert_eq!(disk::read(lab.root.join("out (2)"))?, b"new");
    Ok(())
}
