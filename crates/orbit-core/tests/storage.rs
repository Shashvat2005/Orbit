#![cfg(unix)]
mod common;
use common::Lab;
use orbit_core::{Access, AttachmentState as State, Engine, EntryKind, Error, MAX_PAGE, ShareId};
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::tempdir;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn stable_after_restart_unregistration_only_forgets_local_grants() -> Test {
    let Lab {
        engine,
        home,
        volume,
        share,
        files,
    } = Lab::new(Access::ReadOnly);
    fs::write(files.join("keep"), b"preserved")?;
    let device = engine.device_id()?;
    assert_ne!(Engine::open(tempdir()?.path())?.device_id()?, device);
    drop(engine);
    let mut reopened = Engine::open(home.path())?;
    assert_eq!(reopened.device_id()?, device);
    assert_eq!(reopened.register("alpha", false)?.id, volume);
    assert_eq!(reopened.shares()?[0].id, share);
    assert_eq!(reopened.metadata(share, Path::new("keep"))?.bytes, 9);
    assert!(matches!(
        reopened.grant(volume, Access::ReadWrite),
        Err(Error::Conflict)
    ));
    reopened.unregister(volume)?;
    assert!(reopened.shares()?.is_empty() && reopened.volumes()?.is_empty());
    assert_eq!(fs::read(files.join("keep"))?, b"preserved");
    assert_eq!(reopened.register("alpha", false)?.id, volume);
    assert!(matches!(
        reopened.directory(share, Path::new("")),
        Err(Error::Denied)
    ));
    assert!(reopened.shares()?.is_empty());
    Ok(())
}

#[test]
fn disconnect_remount_and_foreign_slot_are_distinct() -> Test {
    let Lab {
        mut engine,
        home,
        volume,
        share,
        files,
    } = Lab::new(Access::ReadOnly);
    let original = files.parent().expect("slot");
    let slots = original.parent().expect("slots");
    let moved = home.path().join("unplugged");
    fs::rename(original, &moved)?;
    assert_eq!(engine.volumes()?[0].state, State::Disconnected);
    assert!(matches!(
        engine.directory(share, Path::new("")),
        Err(Error::Unavailable)
    ));
    let second = engine.register("alpha", false)?;
    assert_ne!(second.id, volume);
    assert!(engine.directory(share, Path::new("")).is_err());
    fs::rename(&moved, slots.join("beta"))?;
    let v = engine
        .volumes()?
        .into_iter()
        .find(|v| v.id == volume)
        .expect("attached");
    assert_eq!(
        (v.name.as_str(), v.slot.as_deref(), v.state),
        ("alpha", Some("beta"), State::Mounted)
    );
    engine.directory(share, Path::new(""))?;
    Ok(())
}

#[test]
fn clone_is_quarantined_even_when_the_original_leaves() -> Test {
    let mut lab = Lab::new(Access::ReadOnly);
    let slot = lab.files.parent().expect("slot");
    let clone = slot.with_file_name("clone");
    fs::create_dir_all(clone.join(".orbit"))?;
    fs::create_dir(clone.join("files"))?;
    fs::copy(
        slot.join(".orbit/volume.json"),
        clone.join(".orbit/volume.json"),
    )?;
    assert!(matches!(
        lab.engine.register("clone", false),
        Err(Error::Duplicate)
    ));
    assert_eq!(lab.engine.volumes()?[0].state, State::Duplicate);
    assert!(matches!(
        lab.engine.directory(lab.share, Path::new("")),
        Err(Error::Duplicate)
    ));
    fs::rename(slot, lab.home.path().join("elsewhere"))?;
    assert_eq!(lab.engine.volumes()?[0].state, State::Unrecognized);
    assert!(matches!(
        lab.engine.register("clone", false),
        Err(Error::Duplicate)
    ));
    assert!(lab.engine.directory(lab.share, Path::new("")).is_err());
    Ok(())
}

#[test]
fn damaged_or_unsupported_markers_never_get_replaced() -> Test {
    let mut lab = Lab::new(Access::ReadOnly);
    let marker = lab.files.parent().expect("slot").join(".orbit/volume.json");
    let mut future: serde_json::Value = serde_json::from_slice(&fs::read(&marker)?)?;
    future["version"] = 2.into();
    for invalid in [
        serde_json::to_vec(&future)?,
        b"{bad".to_vec(),
        vec![b' '; 4097],
    ] {
        fs::write(&marker, &invalid)?;
        assert!(matches!(
            lab.engine.register("alpha", false),
            Err(Error::Corrupt)
        ));
        assert_eq!(lab.engine.volumes()?[0].state, State::Corrupt);
        assert_eq!(fs::read(&marker)?, invalid);
        assert!(lab.engine.directory(lab.share, Path::new("")).is_err());
    }
    fs::remove_file(&marker)?;
    assert!(matches!(
        lab.engine.register("alpha", false),
        Err(Error::Corrupt)
    ));
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn validates_slots_paths_and_authorization() -> Test {
    let mut lab = Lab::new(Access::ReadOnly);
    for bad in ["", "..", "a/b", "/tmp", "a.b", "A", "a\0b", "a\\b"] {
        assert!(matches!(
            lab.engine.register(bad, false),
            Err(Error::InvalidSlot)
        ));
    }
    for bad in [
        "..",
        "/",
        "./x",
        "x//a",
        "x/..",
        "x/",
        "x\0y",
        "x\\y",
        "../.orbit",
    ] {
        assert!(matches!(
            lab.engine.directory(lab.share, Path::new(bad)),
            Err(Error::InvalidPath)
        ));
    }
    let unknown = "00000000-0000-0000-0000-000000000000".parse::<ShareId>()?;
    assert!(matches!(
        lab.engine.directory(unknown, Path::new("")),
        Err(Error::Denied)
    ));
    lab.engine.revoke(lab.share)?;
    assert!(matches!(
        lab.engine.directory(lab.share, Path::new("")),
        Err(Error::Denied)
    ));
    Ok(())
}

#[test]
fn symlinks_and_directory_substitution_cannot_escape() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    let outside = lab.home.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("secret"), b"private")?;
    symlink(&outside, lab.files.join("link"))?;
    assert_eq!(
        lab.engine.metadata(lab.share, Path::new("link"))?.kind,
        EntryKind::Symlink
    );
    assert!(
        lab.engine
            .metadata(lab.share, Path::new("link/secret"))
            .is_err()
    );
    assert!(lab.engine.directory(lab.share, Path::new("link")).is_err());
    let mut cursor = lab.engine.directory(lab.share, Path::new(""))?;
    fs::rename(&lab.files, lab.files.with_file_name("old"))?;
    symlink(&outside, &lab.files)?;
    assert!(lab.engine.directory(lab.share, Path::new("")).is_err());
    assert!(cursor.page(10).is_err());
    fs::remove_file(&lab.files)?;
    fs::rename(outside, &lab.files)?;
    assert!(matches!(
        lab.engine.directory(lab.share, Path::new("")),
        Err(Error::Denied)
    ));
    Ok(())
}

#[test]
fn metadata_and_private_state_reject_symlinks() -> Test {
    let home = tempdir()?;
    let target = tempdir()?;
    symlink(target.path(), home.path().join(".orbit-dev"))?;
    assert!(Engine::open(home.path()).is_err());
    assert_eq!(fs::read_dir(target.path())?.count(), 0);
    let lab = Lab::new(Access::ReadOnly);
    let marker = lab.files.parent().expect("slot").join(".orbit/volume.json");
    let other = lab.home.path().join("marker");
    fs::rename(&marker, &other)?;
    symlink(&other, &marker)?;
    assert_eq!(lab.engine.volumes()?[0].state, State::Inaccessible);
    assert!(lab.engine.directory(lab.share, Path::new("")).is_err());
    Ok(())
}

#[test]
fn empty_unicode_deep_and_permission_denied() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    assert!(
        lab.engine
            .browse(lab.share, Path::new(""), 0, 10)?
            .entries
            .is_empty()
    );
    let deep = "子/".repeat(60) + "📷.txt";
    let file = lab.files.join(&deep);
    fs::create_dir_all(file.parent().expect("parent"))?;
    fs::write(file, b"hello")?;
    let meta = lab.engine.metadata(lab.share, Path::new(&deep))?;
    assert_eq!((meta.kind, meta.bytes), (EntryKind::File, 5));
    let blocked = lab.files.join("blocked");
    fs::create_dir(&blocked)?;
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000))?;
    let result = lab.engine.directory(lab.share, Path::new("blocked"));
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700))?;
    if !rustix::process::geteuid().is_root() {
        assert!(matches!(result, Err(Error::Denied)))
    }
    Ok(())
}

#[test]
fn bounded_pages_cover_static_directory_once() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    let root = Path::new("");
    for n in 0..1205 {
        fs::File::create(lab.files.join(format!("f{n}")))?;
    }
    assert!(matches!(
        lab.engine.browse(lab.share, root, 0, 0),
        Err(Error::Limit)
    ));
    assert!(matches!(
        lab.engine.browse(lab.share, root, 0, MAX_PAGE + 1),
        Err(Error::Limit)
    ));
    assert!(matches!(
        lab.engine.browse(lab.share, root, usize::MAX, 1),
        Err(Error::Limit)
    ));
    let mut cursor = lab.engine.directory(lab.share, root)?;
    let mut names = HashSet::new();
    loop {
        let page = cursor.page(97)?;
        assert!(page.entries.len() <= 97);
        for entry in page.entries {
            assert!(names.insert(entry.name));
        }
        let Some(next) = page.next_offset else { break };
        assert_eq!(next, names.len());
    }
    assert_eq!(names.len(), 1205);
    let end = lab.engine.browse(lab.share, root, 1200, 10)?;
    assert_eq!(end.entries.len(), 5);
    assert_eq!(end.next_offset, None);
    Ok(())
}

#[test]
fn migration_rollback_unknown_version_and_foreign_database() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    let db = lab.home.path().join(".orbit-dev/catalog.sqlite3");
    drop(lab.engine);
    {
        let conn = rusqlite::Connection::open(&db)?;
        conn.execute_batch("BEGIN IMMEDIATE; DELETE FROM shares;")?;
        // Drop with an unfinished transaction.
    }
    let reopened = Engine::open(lab.home.path())?;
    assert_eq!(reopened.schema_version(), 7);
    assert_eq!(reopened.shares()?[0].id, lab.share);
    drop(reopened);
    rusqlite::Connection::open(&db)?.execute_batch("PRAGMA user_version=500;")?;
    assert!(matches!(Engine::open(lab.home.path()), Err(Error::Schema)));
    let foreign = tempdir()?;
    let state = foreign.path().join(".orbit-dev");
    fs::create_dir(&state)?;
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
    rusqlite::Connection::open(state.join("catalog.sqlite3"))?
        .execute_batch("CREATE TABLE other(id INTEGER);")?;
    assert!(matches!(Engine::open(foreign.path()), Err(Error::Schema)));
    Ok(())
}

#[test]
fn cursor_checks_revocation_between_pages_and_marks_vanished_entries() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    for name in ["left", "right"] {
        fs::write(lab.files.join(name), b"entry")?;
    }
    let mut control = Engine::open(lab.home.path())?;
    let mut cursor = lab.engine.directory(lab.share, Path::new(""))?;
    let first = cursor.page(1)?;
    let remaining = if first.entries[0].name == "left" {
        "right"
    } else {
        "left"
    };
    fs::remove_file(lab.files.join(remaining))?;
    let second = cursor.page(1)?;
    assert_eq!(second.entries[0].name, remaining);
    assert!(matches!(
        second.entries[0].details,
        orbit_core::EntryDetails::Inaccessible { .. }
    ));
    let mut unread = lab.engine.directory(lab.share, Path::new(""))?;
    control.revoke(lab.share)?;
    assert!(matches!(cursor.page(1), Err(Error::Denied)));
    assert!(matches!(unread.page(1), Err(Error::Denied)));
    Ok(())
}

#[test]
fn another_host_can_explicitly_recognize_an_id_without_inheriting_shares() -> Test {
    let first = Lab::new(Access::ReadWrite);
    let home = tempdir()?;
    let mut second = Engine::open(home.path())?;
    let new_slot = home.path().join(".orbit-dev/slots/portable");
    fs::rename(first.files.parent().expect("slot"), new_slot)?;
    assert!(second.volumes()?.is_empty());
    assert_eq!(second.register("portable", false)?.id, first.volume);
    assert!(second.shares()?.is_empty());
    assert!(matches!(
        second.directory(first.share, Path::new("")),
        Err(Error::Denied)
    ));
    assert_eq!(first.engine.volumes()?[0].state, State::Disconnected);
    Ok(())
}

#[test]
fn concurrent_registration_preserves_one_identity() -> Test {
    let home = tempdir()?;
    let mut a = Engine::open(home.path())?;
    let mut b = Engine::open(home.path())?;
    let barrier = std::sync::Barrier::new(2);
    let (x, y) = std::thread::scope(|scope| {
        let x = scope.spawn(|| {
            barrier.wait();
            a.register("same", false)
        });
        let y = scope.spawn(|| {
            barrier.wait();
            b.register("same", false)
        });
        (x.join().expect("thread A"), y.join().expect("thread B"))
    });
    assert_eq!(x?.id, y?.id);
    assert_eq!(a.volumes()?.len(), 1);
    assert_eq!(a.device_id()?, b.device_id()?);
    Ok(())
}
