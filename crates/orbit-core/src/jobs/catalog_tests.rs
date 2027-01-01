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
    let skipped_history = lab.e.history(&HistoryQuery {
        job: Some(skipped.id),
        status: Some("skipped".into()),
        limit: 1,
        ..Default::default()
    })?;
    assert_eq!(skipped_history["items"][0]["state"], "skipped");
    assert!(skipped_history["items"][0]["digest"].is_null());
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

#[test]
fn exact_lookup_and_duplicates_are_scoped_and_read_only() -> Result<()> {
    let mut lab = Lab::new()?;
    disk::write(lab.roots[0].join("src"), b"same")?;
    for (n, dst) in [(0, "one"), (1, "two")] {
        let spec = lab.submit(0, n, "src", dst, Conflict::Fail)?;
        lab.run(&spec.id)?;
    }
    let hash = blake3::hash(b"same").to_hex().to_string();
    let q = CatalogPage {
        live: true,
        ..Default::default()
    };
    let group = lab.e.catalog_duplicates(4, q)?;
    assert_eq!(group["groups"][0]["known_locations"], 2);
    assert_eq!(group["groups"][0]["volume_count"], 2);
    assert_eq!(group["groups"][0]["redundant_logical_bytes"], 4);
    let locs = lab.e.catalog_locate(&hash, q)?;
    let first = &locs["locations"][0];
    assert_eq!(first["path"], "two");
    assert_eq!(first["file_state"], "metadata_matches");
    let id = first["location_id"].as_str().ok_or(Error::Schema)?;
    let item = first["item_id"].as_str().ok_or(Error::Schema)?;
    let stop = AtomicBool::new(false);
    for input in [
        ContentLookup::Digest(hash.clone()),
        ContentLookup::Item(item.into()),
        ContentLookup::File(lab.shares[0], "src".into()),
    ] {
        let data = lab.e.catalog_lookup(input, q, &stop)?;
        assert_eq!(data["locations"], locs["locations"]);
    }
    let scoped = CatalogPage {
        share: Some(lab.shares[0]),
        ..q
    };
    assert!(lab.e.catalog_duplicates(0, scoped)?["groups"][0].is_null());
    assert!(lab.e.catalog_inspect(id, scoped).is_err());
    assert!(
        lab.e
            .catalog_lookup(ContentLookup::Item(item.into()), scoped, &stop)
            .is_err()
    );
    assert!(
        lab.e
            .catalog_lookup(
                ContentLookup::File(lab.shares[0], "../files/src".into()),
                q,
                &stop
            )
            .is_err()
    );
    disk::write(lab.roots[1].join("two"), b"changed")?;
    assert_eq!(lab.e.catalog_inspect(id, q)?["file_state"], "changed");
    disk::remove_file(lab.roots[1].join("two"))?;
    assert_eq!(lab.e.catalog_inspect(id, q)?["file_state"], "missing");
    lab.e.revoke(lab.shares[1])?;
    assert!(lab.e.catalog_locate(&hash, q)?["locations"][1].is_null());
    assert!(lab.e.catalog_inspect(id, q).is_err());
    Ok(())
}

#[test]
fn superseded_locations_remain_in_lookup_but_leave_duplicate_groups() -> Result<()> {
    let lab = Lab::new()?;
    let hash = blake3::hash(b"").to_hex().to_string();
    for (i, bytes) in [b"".as_slice(), b"", b"new"].into_iter().enumerate() {
        let n = i.min(1);
        disk::write(lab.roots[0].join("source"), bytes)?;
        if i == 2 {
            disk::remove_file(lab.roots[1].join("same"))?;
        }
        let spec = lab.submit(0, n, "source", "same", Conflict::Fail)?;
        lab.run(&spec.id)?;
        if i == 1 {
            assert_eq!(
                lab.e.catalog_duplicates(0, Default::default())?["groups"][0]["bytes"],
                0
            )
        }
    }
    let q = CatalogPage::default();
    assert!(lab.e.catalog_duplicates(0, q)?["groups"][0].is_null());
    assert!(lab.e.catalog_locate(&hash, q)?["locations"][1].is_null());
    let data = lab
        .e
        .catalog_lookup(ContentLookup::Digest(hash), q, &AtomicBool::new(false))?;
    assert_eq!(data["locations"][0]["last_result"], "superseded");
    Ok(())
}

#[test]
fn catalog_follows_volume_not_slot_and_rejects_ambiguous_markers() -> Result<()> {
    let mut lab = Lab::new()?;
    disk::write(lab.roots[0].join("source"), b"history")?;
    let spec = lab.submit(0, 1, "source", "target", Conflict::Fail)?;
    lab.run(&spec.id)?;
    let q = CatalogPage {
        live: true,
        ..Default::default()
    };
    let digest = blake3::hash(b"history").to_hex().to_string();
    let first = lab.e.catalog_locate(&digest, q)?;
    let id = first["locations"][0]["location_id"]
        .as_str()
        .ok_or(Error::Schema)?;
    let slot = lab.roots[1].parent().ok_or(Error::Schema)?;
    let slots = slot.parent().ok_or(Error::Schema)?;
    let away = lab._home.path().join("away");
    disk::rename(slot, &away)?;
    assert_eq!(
        lab.e.catalog_inspect(id, q)?["volume_state"],
        "disconnected"
    );
    lab.e.register("catalog-b", false)?;
    disk::write(slot.join("files/target"), b"unrelated")?;
    assert_eq!(lab.e.catalog_inspect(id, q)?["file_state"], "offline");
    let moved = slots.join("renamed");
    disk::rename(away, &moved)?;
    assert_eq!(lab.e.catalog_inspect(id, q)?["slot"], "renamed");
    assert_eq!(
        lab.e.catalog_inspect(id, q)?["file_state"],
        "metadata_matches"
    );
    disk::create_dir_all(slots.join("clone/.orbit"))?;
    disk::copy(
        moved.join(".orbit/volume.json"),
        slots.join("clone/.orbit/volume.json"),
    )?;
    let row = lab.e.catalog_inspect(id, q)?;
    assert_eq!(row["volume_state"], "duplicate");
    assert_eq!(row["file_state"], "ambiguous");
    let report = lab.e.verify_catalog(
        VerifySelection::Share(lab.shares[1]),
        &AtomicBool::new(false),
        |_| {},
    )?;
    assert_eq!(report["outcomes"]["ambiguous"], 1);
    Ok(())
}

#[test]
fn verification_keeps_expected_content_and_separates_stale_from_offline() -> Result<()> {
    let lab = Lab::new()?;
    let stop = AtomicBool::new(false);
    let digest = blake3::hash(b"good").to_hex().to_string();
    disk::write(lab.roots[0].join("src"), b"good")?;
    for n in 0..2 {
        let spec = lab.submit(0, n, "src", "out", Conflict::Fail)?;
        lab.run(&spec.id)?;
    }
    let initial = lab.e.catalog_stats(None)?;
    assert_eq!(initial["logical_bytes"], 8);
    assert_eq!(initial["multiple_volumes"], 1);
    assert_eq!(initial["pending_verification"], 2);
    let report = lab
        .e
        .verify_catalog(VerifySelection::Content(digest.clone()), &stop, |_| {})?;
    assert_eq!(report["outcomes"]["verified"], 2);
    assert_eq!(lab.e.catalog_stats(None)?["pending_verification"], 0);
    disk::write(lab.roots[1].join("out"), b"edit")?;
    let selected = VerifySelection::Share(lab.shares[1]);
    let report = lab.e.verify_catalog(selected.clone(), &stop, |_| {})?;
    assert_eq!(report["outcomes"]["changed"], 1);
    let q = CatalogPage {
        share: Some(lab.shares[1]),
        ..Default::default()
    };
    assert_eq!(
        lab.e.catalog_locate(&digest, q)?["locations"][0]["last_result"],
        "changed"
    );
    assert!(lab.e.catalog_duplicates(0, Default::default())?["groups"][0].is_null());
    let slot = lab.roots[1].parent().ok_or(Error::Schema)?;
    let away = lab._home.path().join("away");
    disk::rename(slot, &away)?;
    assert_eq!(
        lab.e.verify_catalog(selected.clone(), &stop, |_| {})?["outcomes"]["offline"],
        1
    );
    let stale = lab.e.catalog_stats(None)?;
    for key in ["offline", "changed", "single_location"] {
        assert_eq!(stale[key], 1)
    }
    assert_eq!(stale["redundant_logical_bytes"], 0);
    assert_eq!(lab.e.catalog_stats(Some(lab.shares[0]))?["offline"], 0);
    disk::rename(&away, slot)?;
    disk::remove_file(lab.roots[1].join("out"))?;
    assert_eq!(
        lab.e.verify_catalog(selected.clone(), &stop, |_| {})?["outcomes"]["missing"],
        1
    );
    assert_eq!(lab.e.catalog_stats(None)?["missing"], 1);
    std::os::unix::fs::symlink(lab.roots[0].join("out"), lab.roots[1].join("out"))?;
    assert_eq!(
        lab.e.verify_catalog(selected, &stop, |_| {})?["outcomes"]["denied"],
        1
    );
    assert_eq!(lab.e.catalog_stats(None)?["inaccessible"], 1);
    Ok(())
}

#[test]
fn integrity_cancel_mutation_and_revocation_cannot_confirm_a_digest() -> Result<()> {
    use std::sync::atomic::Ordering;
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("src"), vec![7; 700_000])?;
    let spec = lab.submit(0, 1, "src", "out", Conflict::Fail)?;
    lab.run(&spec.id)?;
    let item = lab.e.history(&HistoryQuery {
        limit: 1,
        ..Default::default()
    })?;
    let id = item["items"][0]["location_id"]
        .as_str()
        .ok_or(Error::Schema)?
        .to_string();
    let selected = VerifySelection::Locations(vec![id.clone(), id.clone()]);
    let stop = AtomicBool::new(false);
    let result = lab.e.verify_catalog(selected.clone(), &stop, |_| {
        stop.store(true, Ordering::Relaxed)
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(lab.e.catalog_inspect(&id, Default::default())?["checked_at"].is_null());
    stop.store(false, Ordering::Relaxed);
    let mut once = false;
    let result = lab.e.verify_catalog(selected.clone(), &stop, |event| {
        if !once && event["bytes"].is_number() {
            once = true;
            disk::write(lab.roots[1].join("out"), vec![8; 700_000])
                .expect("modify generated fixture");
        }
    })?;
    assert_eq!(result["outcomes"]["modified_during_verification"], 1);
    let mut second = Engine::open(lab._home.path())?;
    let mut revoked = false;
    let result = lab.e.verify_catalog(selected.clone(), &stop, |event| {
        if !revoked && event["bytes"].is_number() {
            second.revoke(lab.shares[1]).expect("revoke test share");
            revoked = true;
        }
    })?;
    assert_eq!(result["outcomes"]["superseded_or_denied"], 1);
    assert!(matches!(
        lab.e.verify_catalog(selected, &stop, |_| {}),
        Err(Error::Denied)
    ));
    assert_eq!(lab.e.catalog_stats(None)?["known_locations"], 0);
    Ok(())
}

#[test]
fn a_delayed_check_cannot_restore_stale_evidence() -> Result<()> {
    let lab = Lab::new()?;
    disk::write(lab.roots[0].join("src"), b"good")?;
    let spec = lab.submit(0, 1, "src", "out", Conflict::Fail)?;
    lab.run(&spec.id)?;
    let other = Engine::open(lab._home.path())?;
    let stop = AtomicBool::new(false);
    let selection = VerifySelection::Share(lab.shares[1]);
    let result = lab.e.verify_catalog(selection.clone(), &stop, |event| {
        if event["result"] == "verified" {
            disk::write(lab.roots[1].join("out"), b"edit").expect("change the test fixture");
            let fresh = other
                .verify_catalog(selection.clone(), &stop, |_| {})
                .expect("newer completed check");
            assert_eq!(fresh["outcomes"]["changed"], 1);
        }
    })?;
    assert_eq!(result["outcomes"]["superseded_or_denied"], 1);
    assert_eq!(lab.e.catalog_stats(None)?["changed"], 1);
    Ok(())
}
