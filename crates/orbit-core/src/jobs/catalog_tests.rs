use super::*;
use crate::Access;
use std::{fs as disk, path::PathBuf, sync::atomic::AtomicBool};

struct Lab {
    e: Engine,
    roots: [PathBuf; 2],
    shares: [ShareId; 2],
    _home: tempfile::TempDir,
}

impl Lab {
    fn new() -> Result<Self> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open(home.path())?;
        let mut roots = Vec::new();
        let mut shares = Vec::new();
        for slot in ["catalog-a", "catalog-b"] {
            let volume = e.register(slot, false)?.id;
            shares.push(e.grant(volume, Access::ReadWrite)?.id);
            roots.push(
                home.path()
                    .join(".orbit-dev/slots")
                    .join(slot)
                    .join("files"),
            );
        }
        Ok(Self {
            e,
            roots: roots.try_into().map_err(|_| Error::Schema)?,
            shares: shares.try_into().map_err(|_| Error::Schema)?,
            _home: home,
        })
    }

    fn submit(
        &self,
        from: usize,
        to: usize,
        src: &str,
        dst: &str,
        policy: Conflict,
    ) -> Result<TransferSpec> {
        let spec = TransferSpec {
            id: uuid("")?,
            from_share: self.shares[from],
            to_share: self.shares[to],
            from: src.into(),
            to: dst.into(),
            source: None,
            rate: 0,
            checkpoint: 256,
            policy,
        };
        self.e
            .transfer(TransferCommand::Submit { spec: spec.clone() })?;
        Ok(spec)
    }

    fn run(&self, id: &str) -> Result<Value> {
        let _lease = self.e.exclusive()?;
        self.e.recover_jobs()?;
        while self.e.execute_next(&AtomicBool::new(false), 4)? {}
        self.e.status(id, None)
    }

    fn publications(&self, job: &str) -> Result<i64> {
        Ok(self.e.conn.query_row(
            "SELECT count(*) FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id WHERE i.job=?",
            [job],
            |r| r.get(0),
        )?)
    }
}

#[test]
fn same_bytes_different_names_and_group_files_share_content_objects() -> Result<()> {
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("same-a"), b"repeat")?;
    disk::write(lab.roots[0].join("same-b"), b"repeat")?;
    let first = lab.submit(0, 0, "same-a", "renamed-a", Conflict::Fail)?;
    assert_eq!(lab.run(&first.id)?["state"], "completed");
    let second = lab.submit(0, 1, "same-b", "renamed-b", Conflict::Fail)?;
    assert_eq!(lab.run(&second.id)?["state"], "completed");
    let shared_content: i64 = lab.e.conn.query_row(
        "SELECT count(DISTINCT p.content_id) FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id WHERE i.job IN (?,?)",
        [&first.id, &second.id],
        |r| r.get(0),
    )?;
    assert_eq!(shared_content, 1);

    let input = lab.roots[0].join("tree");
    disk::create_dir(&input)?;
    disk::write(input.join("duplicate-1"), b"group")?;
    disk::write(input.join("duplicate-2"), b"group")?;
    disk::write(input.join("empty"), b"")?;
    disk::write(input.join("distinct"), b"other")?;
    let grouped = lab.submit(0, 1, "tree", "grouped", Conflict::Fail)?;
    assert_eq!(lab.run(&grouped.id)?["state"], "completed");

    assert_eq!(lab.publications(&first.id)?, 1);
    assert_eq!(lab.publications(&second.id)?, 1);
    assert_eq!(lab.publications(&grouped.id)?, 4);
    let volume_count: i64 = lab.e.conn.query_row(
        "SELECT count(DISTINCT l.volume_id) FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id JOIN jobs j ON j.id=i.job JOIN catalog_locations l ON l.id=p.location_id WHERE j.id IN (?,?)",
        [&first.id, &second.id],
        |r| r.get(0),
    )?;
    assert_eq!(volume_count, 2);
    let objects: i64 = lab
        .e
        .conn
        .query_row("SELECT count(*) FROM content_objects", [], |r| r.get(0))?;
    assert_eq!(objects, 4); // repeat, group, empty, and other
    let grouped_files: i64 = lab.e.conn.query_row(
        "SELECT count(*) FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id WHERE i.job=? AND i.directory=0",
        [&grouped.id],
        |r| r.get(0),
    )?;
    let grouped_dirs: i64 = lab.e.conn.query_row(
        "SELECT count(*) FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id WHERE i.job=? AND i.directory=1",
        [&grouped.id],
        |r| r.get(0),
    )?;
    assert_eq!(grouped_files, 4);
    assert_eq!(grouped_dirs, 0);
    Ok(())
}

#[test]
fn replay_is_idempotent_and_replacement_preserves_publication_history() -> Result<()> {
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("source"), b"before")?;
    let first = lab.submit(0, 1, "source", "same-path", Conflict::Fail)?;
    assert_eq!(lab.run(&first.id)?["state"], "completed");
    lab.e.transfer(TransferCommand::Submit {
        spec: first.clone(),
    })?;
    assert_eq!(lab.publications(&first.id)?, 1);

    disk::remove_file(lab.roots[1].join("same-path"))?;
    disk::write(lab.roots[0].join("source"), b"after!")?;
    let second = lab.submit(0, 1, "source", "same-path", Conflict::Fail)?;
    assert_eq!(lab.run(&second.id)?["state"], "completed");
    let history: Vec<(String, i64, i64, String, String)> = {
        let mut stmt = lab.e.conn.prepare(
            "SELECT l.id,p.content_id,c.size,j.owner,j.destination FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id JOIN jobs j ON j.id=i.job JOIN catalog_locations l ON l.id=p.location_id JOIN content_objects c ON c.id=p.content_id WHERE j.id IN (?,?) ORDER BY j.id",
        )?;
        stmt.query_map([&first.id, &second.id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].0, history[1].0);
    assert_ne!(history[0].1, history[1].1);
    assert_eq!(history.iter().map(|row| row.2).collect::<Vec<_>>(), [6, 6]);
    assert_eq!(history[0].3, history[1].3);
    assert_eq!(history[0].4, lab.shares[1].to_string());
    assert_eq!(history[1].4, lab.shares[1].to_string());
    assert_eq!(lab.publications(&first.id)?, 1);
    assert_eq!(lab.publications(&second.id)?, 1);
    Ok(())
}

#[test]
fn skipped_and_conflicting_items_do_not_create_catalog_facts() -> Result<()> {
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("source"), b"new bytes")?;
    disk::write(lab.roots[1].join("target"), b"existing")?;
    let conflict = lab.submit(0, 1, "source", "target", Conflict::Fail)?;
    assert_eq!(lab.run(&conflict.id)?["state"], "failed");
    assert_eq!(lab.publications(&conflict.id)?, 0);
    let skipped = lab.submit(0, 1, "source", "target", Conflict::Skip)?;
    assert_eq!(lab.run(&skipped.id)?["state"], "completed");
    assert_eq!(lab.publications(&skipped.id)?, 0);
    let facts: (i64, i64, i64) = lab.e.conn.query_row(
        "SELECT (SELECT count(*) FROM catalog_publications),(SELECT count(*) FROM catalog_locations),(SELECT count(*) FROM content_objects)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(facts, (0, 0, 0));
    Ok(())
}

#[test]
fn history_retains_failed_attempt_and_one_success_across_replay() -> Result<()> {
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("file.a_b.TXT"), b"some")?;
    let dst = lab.roots[1].join("renamed");
    disk::write(&dst, b"exists")?;
    let spec = lab.submit(0, 1, "file.a_b.TXT", "renamed", Conflict::Fail)?;
    assert_eq!(lab.run(&spec.id)?["state"], "failed");
    disk::remove_file(&dst)?;
    lab.e.transfer(TransferCommand::Control {
        id: spec.id.clone(),
        action: "retry".into(),
        request_id: uuid("")?,
        policy: None,
    })?;
    assert_eq!(lab.run(&spec.id)?["state"], "completed");
    lab.e
        .transfer(TransferCommand::Submit { spec: spec.clone() })?;
    disk::remove_file(dst)?;
    let timeline = lab.e.history_inspect(&spec.id, 0, 100)?;
    let events = timeline["events"].as_array().ok_or(Error::Schema)?;
    for outcome in ["failed", "retry", "completed"] {
        assert_eq!(
            events
                .iter()
                .filter(|e| e["kind"] == "item" && e["outcome"] == outcome)
                .count(),
            1,
            "{events:?}"
        );
    }
    assert_eq!(lab.e.history_inspect(&spec.id, 0, 1)?["next_offset"], 1);
    assert_eq!(
        lab.e.history_inspect(&spec.id, 1, 1)?["events"][0],
        events[1]
    );
    let job = &timeline["job"];
    let mut q = HistoryQuery {
        from: job["created_at"].as_i64(),
        until: Some(job["created_at"].as_i64().expect("history field") + 1),
        direction: Some("local".into()),
        device: Some(
            job["destination_device"]
                .as_str()
                .expect("history field")
                .into(),
        ),
        volume: Some(job["source_volume"].as_str().expect("history field").into()),
        share: Some(lab.shares[1].to_string()),
        extension: Some("txt".into()),
        filename: Some("file.a_b.TXT".into()),
        min_size: Some(4),
        max_size: Some(4),
        status: Some("failed".into()),
        limit: 1,
        digest: Some(blake3::hash(b"some").to_hex().to_string()),
        ..Default::default()
    };
    assert_eq!(lab.e.history_list(&q)?["jobs"][0]["job_id"], spec.id);
    let items = lab.e.history(&q)?;
    assert_eq!(items["items"][0]["state"], "completed");
    assert_eq!(items["items"][0]["dst"], "renamed");
    assert!(items["next_offset"].is_null());
    q.filename = Some("file.a%b.TXT".into());
    assert!(lab.e.history(&q)?["items"][0].is_null());
    q.limit = 101;
    assert!(matches!(lab.e.history(&q), Err(Error::Limit)));
    Ok(())
}
