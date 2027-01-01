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

#[test]
fn nested_partial_with_unicode_empty_and_link_retry() -> Result<()> {
    use std::os::unix::fs::{MetadataExt, symlink};
    let lab = Fixture::new(b"")?;
    let root = lab.root.join("in");
    disk::remove_file(&root)?;
    let deep = "sub/".repeat(18);
    disk::create_dir_all(root.join(&deep))?;
    disk::create_dir(root.join("empty"))?;
    disk::write(root.join("雪.jpg"), b"one")?;
    disk::write(root.join(&deep).join("雪.jpg"), vec![4; 1048583])?;
    disk::write(root.join(".hidden"), b"")?;
    symlink("..", root.join("loop"))?;
    let s = lab.run()?;
    assert_eq!(s["state"], "partial", "{s}");
    assert_eq!(s["failed_items"], 1);
    let target = lab.root.join("out");
    assert!(!target.join("loop").exists());
    assert!(target.join("empty").is_dir());
    assert_eq!(
        disk::read(target.join(&deep).join("雪.jpg"))?,
        vec![4; 1048583]
    );
    assert!(disk::read(target.join(".hidden"))?.is_empty());
    let ino = disk::metadata(target.join("雪.jpg"))?.ino();
    disk::remove_file(root.join("loop"))?;
    disk::write(root.join("loop"), b"fixed")?;
    lab.e.transfer(TransferCommand::Control {
        id: lab.id.clone(),
        action: "retry".into(),
        request_id: String::new(),
        policy: None,
    })?;
    assert_eq!(lab.run()?["state"], "completed");
    assert_eq!(disk::read(target.join("loop"))?, b"fixed");
    assert_eq!(disk::metadata(target.join("雪.jpg"))?.ino(), ino);
    Ok(())
}

#[test]
fn ask_and_skip_apply_to_whole_folder_and_block_recursive_destination() -> Result<()> {
    let lab = Fixture::new(b"")?;
    disk::remove_file(lab.root.join("in"))?;
    disk::create_dir(lab.root.join("in"))?;
    disk::create_dir(lab.root.join("out"))?;
    disk::write(lab.root.join("in/source"), b"x")?;
    lab.e
        .conn
        .execute("UPDATE jobs SET policy=?", [encode(&Conflict::Ask)?])?;
    assert_eq!(lab.run()?["state"], "conflict");
    lab.e.transfer(TransferCommand::Control {
        id: lab.id.clone(),
        action: "resume".into(),
        request_id: String::new(),
        policy: Some(Conflict::Skip),
    })?;
    assert_eq!(lab.run()?["skipped_items"], 1);
    assert!(!lab.root.join("out/source").exists());
    let mut spec = lab.e.job(&lab.id, None)?.spec;
    spec.id = uuid("")?;
    spec.to = "in/child".into();
    let id = spec.id.clone();
    lab.e.transfer(TransferCommand::Submit { spec })?;
    lab.run()?;
    assert_eq!(lab.e.status(&id, None)?["state"], "failed");
    assert!(!lab.root.join("in/child").exists());
    Ok(())
}

#[test]
fn page_boundary_yields_to_files_and_rejects_directory_change() -> Result<()> {
    let lab = Fixture::new(b"")?;
    let dir = lab.root.join("in");
    disk::remove_file(&dir)?;
    disk::create_dir(&dir)?;
    for i in 0..70 {
        disk::write(dir.join(i.to_string()), [i])?
    }
    let job = lab.e.job(&lab.id, None)?;
    let stop = AtomicBool::new(false);
    let run = scheduler::Run {
        e: &lab.e,
        job: &job,
        stop: &stop,
    };
    let mut origin = origin::Origin::new(&lab.e, &job)?;
    for _ in 0..3 {
        let mut item = run.next()?.ok_or(Error::Missing)?;
        run.copy_item(&mut item, &mut origin)?;
    }
    let halfway = lab.e.status(&lab.id, None)?;
    assert_eq!(halfway["items"], 65);
    assert_eq!(halfway["verified"], 1);
    disk::write(dir.join("new"), b"changed")?;
    let mut item = run.next_in(&["listing"])?.ok_or(Error::Missing)?;
    assert!(matches!(
        run.copy_item(&mut item, &mut origin),
        Err(Error::Changed)
    ));
    Ok(())
}
