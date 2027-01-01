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
        assert!(self.e.execute_next(&AtomicBool::new(false), 4)?);
        self.e.status(&self.id, None)
    }
    fn interrupt(&self, amount: usize) -> Result<PathBuf> {
        let name = uuid("")?;
        let mut stage = fs::create(&self.e.staging, name.as_ref())?;
        let bytes = &disk::read(self.root.join("in"))?[..amount];
        stage.write_all(bytes)?;
        stage.sync_all()?;
        let binding = format!("{name}/{}", fs::binding(&stage)?);
        let job = self.e.job(&self.id, None)?;
        let source = origin::Origin::new(&self.e, &job)?.inspect("in")?;
        let parent = fs::binding(&disk::File::open(&self.root)?)?;
        self.e.conn.execute(
            "UPDATE transfer_items SET binding=?,offset=?,size=?,digest=?,version=?,parent=?",
            params![
                binding,
                amount as i64,
                source.size as i64,
                blake3::hash(bytes).to_hex().as_str(),
                source.version,
                parent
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
        let n: i64 =
            lab.e
                .conn
                .query_row("SELECT count(*) FROM catalog_publications", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(n, i64::from(!replace));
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
        sync_width: 4,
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

#[test]
fn missing_source_or_parent_stamp_cannot_adopt_old_prefix() -> Result<()> {
    for field in ["version", "parent"] {
        let lab = Fixture::new(b"old prefix and suffix")?;
        lab.interrupt(10)?;
        lab.e
            .conn
            .execute(&format!("UPDATE transfer_items SET {field}=NULL"), [])?;
        disk::write(lab.root.join("in"), b"new prefix and suffix")?;
        assert_eq!(lab.run()?["state"], "failed");
        assert!(!lab.root.join("out").exists());
    }
    Ok(())
}

#[test]
fn before_rename_resume_and_late_collision_preserve_both_files() -> Result<()> {
    let lab = Fixture::new(b"original")?;
    let stage = lab.interrupt(8)?;
    lab.e
        .conn
        .execute("UPDATE transfer_items SET state='publishing'", [])?;
    let item_state = lab.e.job(&lab.id, None)?;
    let stop = AtomicBool::new(false);
    let run = scheduler::Run {
        e: &lab.e,
        job: &item_state,
        stop: &stop,
        sync_width: 4,
    };
    let item = run.next()?.ok_or(Error::Missing)?;
    disk::write(lab.root.join("out"), b"racer")?;
    {
        let _tx = lab.e.writer()?;
        assert!(matches!(run.rename_stage(&item), Err(Error::Conflict)));
    }
    assert_eq!(disk::read(&stage)?, b"original");
    assert_eq!(disk::read(lab.root.join("out"))?, b"racer");
    disk::rename(lab.root.join("out"), lab.root.join("other"))?;
    let result = lab.run()?;
    assert_eq!(result["verified"], 8);
    assert_eq!(result["read_bytes"], 0);
    assert!(!stage.exists());
    assert_eq!(disk::read(lab.root.join("out"))?, b"original");
    Ok(())
}

#[test]
fn permission_failure_and_reserved_names_do_not_discard_eligible_siblings() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let lab = Fixture::new(b"")?;
    let dir = lab.root.join("in");
    disk::remove_file(&dir)?;
    disk::create_dir(&dir)?;
    disk::write(dir.join("CON.txt"), b"reserved")?;
    disk::write(dir.join("available"), b"good")?;
    disk::write(dir.join("private"), b"secret")?;
    disk::set_permissions(dir.join("private"), disk::Permissions::from_mode(0o000))?;
    let denied = disk::File::open(dir.join("private")).is_err();
    let result = lab.run()?;
    assert_eq!(result["state"], "partial");
    assert_eq!(result["failed_items"], 1 + u8::from(denied));
    assert!(!lab.root.join("out/CON.txt").exists());
    assert_eq!(disk::read(lab.root.join("out/available"))?, b"good");
    if denied {
        assert!(!lab.root.join("out/private").exists())
    }
    Ok(())
}

#[test]
fn sparse_tail_range_uses_offsets_beyond_u32_without_streaming_holes() -> Result<()> {
    use std::io::{Seek, SeekFrom};
    let lab = Fixture::new(b"")?;
    let offset = 5_u64 * 1024 * 1024 * 1024 + 17;
    let mut file = disk::OpenOptions::new()
        .write(true)
        .open(lab.root.join("in"))?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(b"tail")?;
    drop(file);
    let job = lab.e.job(&lab.id, None)?;
    let mut origin = origin::Origin::new(&lab.e, &job)?;
    let descriptor = origin.inspect("in")?;
    assert_eq!(descriptor.size, offset + 4);
    let mut tail = Vec::new();
    let digest = origin.read("in", &descriptor, offset, 4, |data| {
        tail.extend_from_slice(data);
        Ok(())
    })?;
    assert_eq!(digest, blake3::hash(b"tail"));
    assert_eq!(tail, b"tail");
    assert!(matches!(
        origin.read("in", &descriptor, u64::MAX, 2, |_| Ok(())),
        Err(Error::Limit)
    ));
    assert!(matches!(
        origin.read("in", &descriptor, 0, 16 * 1024 * 1024 + 1, |_| Ok(())),
        Err(Error::Limit)
    ));
    Ok(())
}

#[test]
fn backoff_stops_then_operator_can_retry() -> Result<()> {
    let lab = Fixture::new(b"retry me")?;
    let slot = lab.root.parent().ok_or(Error::Missing)?;
    let parked = lab._home.path().join("offline");
    disk::rename(slot, &parked)?;
    for i in 0..8 {
        let state = lab.run()?;
        assert_eq!(state["state"], "waiting_storage");
        assert_eq!(state["retries"], i + 1);
        assert_eq!(
            state["due"].as_i64().ok_or(Error::Schema)?
                - state["updated"].as_i64().ok_or(Error::Schema)?,
            1 << i.min(5)
        );
        lab.e.conn.execute("UPDATE jobs SET due=0", [])?;
    }
    assert_eq!(lab.run()?["state"], "failed");
    disk::rename(parked, slot)?;
    assert!(!lab.e.execute_next(&AtomicBool::new(false), 4)?);
    lab.e.transfer(TransferCommand::Control {
        id: lab.id.clone(),
        action: "retry".into(),
        request_id: uuid("")?,
        policy: None,
    })?;
    assert_eq!(lab.run()?["state"], "completed");
    Ok(())
}

#[test]
fn grouped_members_respect_byte_cap_and_recover_missing_and_corrupt_stages() -> Result<()> {
    let lab = Fixture::new(b"")?;
    let input = lab.root.join("in");
    disk::remove_file(&input)?;
    disk::create_dir(&input)?;
    for i in 0..10_u8 {
        disk::write(input.join(i.to_string()), vec![i; 65536])?;
    }
    let job = lab.e.job(&lab.id, None)?;
    let stop = AtomicBool::new(false);
    let run = scheduler::Run {
        e: &lab.e,
        job: &job,
        stop: &stop,
        sync_width: 2,
    };
    let mut origin = origin::Origin::new(&lab.e, &job)?;
    for _ in 0..2 {
        let mut item = run.next()?.ok_or(Error::Missing)?;
        run.copy_item(&mut item, &mut origin)?;
    }
    let item = run.next()?.ok_or(Error::Missing)?;
    assert!(run.try_group(&item, &mut origin)?);
    let halfway = lab.e.status(&lab.id, None)?;
    assert_eq!(halfway["completed_items"], 5);
    assert_eq!(halfway["verified"], 262144);
    let parent = lab.root.join("out");
    // Reconstruct two unpublished intents without touching the other files.
    let mut stmt=lab.e.conn.prepare("SELECT id,dst,binding FROM transfer_items WHERE state='completed' AND directory=0 ORDER BY rowid LIMIT 2")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (i, (id, dst, binding)) in rows.into_iter().enumerate() {
        let path = lab
            ._home
            .path()
            .join(".orbit-dev/staging")
            .join(stream::stage_name(&binding)?);
        disk::rename(lab.root.join(dst), &path)?;
        lab.e.conn.execute(
            "UPDATE transfer_items SET state='publishing' WHERE id=?",
            [id],
        )?;
        if i == 0 {
            disk::remove_file(path)?
        } else {
            disk::write(path, vec![255; 65536])?
        }
    }
    // Losing both names after intent is ambiguous. The owner must wait
    // rather than assume its prior publication never happened.
    assert_eq!(lab.run()?["state"], "waiting_storage");
    // Replay the missing file as a pre-intent interruption instead. This
    // case can be rebuilt, as can the other, still-bound damaged stage.
    lab.e.conn.execute("UPDATE transfer_items SET state='queued',offset=0,digest=NULL WHERE rowid=(SELECT min(rowid) FROM transfer_items WHERE state='publishing')", [])?;
    lab.e.conn.execute("UPDATE jobs SET due=0", [])?;
    let status = lab.run()?;
    assert_eq!(status["state"], "completed");
    assert_eq!(status["verified"], 655360);
    for i in 0..10_u8 {
        assert_eq!(disk::read(parent.join(i.to_string()))?, vec![i; 65536]);
    }
    Ok(())
}

#[test]
fn prefix_and_cancel_never_create_a_publication() -> Result<()> {
    let lab = Fixture::new(b"prefix and uncommitted suffix")?;
    lab.interrupt(6)?;
    lab.e.transfer(TransferCommand::Control {
        id: lab.id.clone(),
        action: "cancel".into(),
        request_id: uuid("")?,
        policy: None,
    })?;
    lab.e.recover_jobs()?;
    assert_eq!(lab.e.status(&lab.id, None)?["state"], "cancelled");
    assert!(!lab.root.join("out").exists());
    assert_eq!(
        lab.e
            .conn
            .query_row("SELECT count(*) FROM content_objects", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn failed_catalog_insert_rolls_back_the_whole_finish_and_reconciles_without_copy() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    for grouped in [false, true] {
        let lab = Fixture::new(b"single")?;
        let input = lab.root.join("in");
        let output = lab.root.join("out");
        if grouped {
            disk::remove_file(&input)?;
            disk::create_dir(&input)?;
            for name in ["a", "b", "c"] {
                disk::write(input.join(name), name)?;
            }
        }
        // Fail the second insert in a group after one member's triggers fired.
        let fail_after = i64::from(grouped);
        lab.e.conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER reject_fact BEFORE INSERT ON catalog_publications
             WHEN (SELECT count(*) FROM catalog_publications)={fail_after}
             BEGIN SELECT RAISE(ABORT,'test'); END;"
        ))?;
        let pending = lab.run()?;
        assert_eq!(pending["state"], "waiting_storage");
        assert_eq!(pending["verified"], 0);
        let n = if grouped { 3 } else { 1 };
        let count = |query: &str| lab.e.conn.query_row(query, [], |r| r.get::<_, i64>(0));
        assert_eq!(
            count("SELECT count(*) FROM transfer_items WHERE state='publishing'")?,
            n
        );
        let successes =
            "SELECT count(*) FROM history_events e JOIN transfer_items i ON e.item_id=i.id
             WHERE e.outcome='completed' AND i.directory=0";
        assert_eq!(count(successes)?, 0);
        assert_eq!(count("SELECT count(*) FROM catalog_publications")?, 0);
        assert_eq!(count("SELECT count(*) FROM catalog_locations")?, 0);
        assert_eq!(count("SELECT count(*) FROM content_objects")?, 0);
        let target = if grouped { output.join("b") } else { output };
        let inode = disk::metadata(&target)?.ino();
        // No source is available at reconciliation. Only the original
        // verified and still-bound destination can satisfy this intent.
        disk::rename(input, lab.root.join("offline"))?;
        lab.e
            .conn
            .execute_batch("DROP TRIGGER reject_fact; UPDATE jobs SET due=0;")?;
        let done = lab.run()?;
        assert_eq!(done["state"], "completed");
        assert_eq!(pending["read_bytes"], done["read_bytes"]);
        assert_eq!(disk::metadata(&target)?.ino(), inode);
        assert_eq!(count("SELECT count(*) FROM catalog_publications")?, n);
        assert_eq!(count(successes)?, n);
        let digest: Vec<u8> = lab.e.conn.query_row(
            "SELECT c.digest FROM catalog_publications p
             JOIN content_objects c ON c.id=p.content_id
             JOIN catalog_locations l ON l.id=p.location_id WHERE l.relative_path=?",
            [if grouped {
                b"out/b".as_slice()
            } else {
                b"out".as_slice()
            }],
            |r| r.get(0),
        )?;
        assert_eq!(digest, blake3::hash(&disk::read(target)?).as_bytes());
        lab.e.check_catalog()?;
    }
    Ok(())
}
