#![cfg(unix)]
use orbit_core::{Engine, Error};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};
use tempfile::tempdir;
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn migration_retains_a_populated_v1_catalog() -> Test {
    let tmp = tempdir()?;
    let state = tmp.path().join(".orbit-dev");
    let root = state.join("slots/unit/files");
    fs::create_dir_all(&root)?;
    let slot = root.parent().expect("slot");
    fs::create_dir(slot.join(".orbit"))?;
    for path in [state.clone(), state.join("slots")] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let device = uuid::Uuid::new_v4().to_string();
    let volume = uuid::Uuid::new_v4().to_string();
    let share = uuid::Uuid::new_v4().to_string();
    let binding = |p: &Path| {
        let m = p.metadata().expect("fixture");
        format!("{}:{}", m.dev(), m.ino())
    };
    fs::write(
        slot.join(".orbit/volume.json"),
        serde_json::to_vec(
            &serde_json::json!({"id":volume,"version":1,"registered_unix_seconds":1}),
        )?,
    )?;
    fs::write(root.join("intact"), b"data")?;
    let conn = Connection::open(state.join("catalog.sqlite3"))?;
    conn.execute_batch(include_str!("../src/schema.sql"))?;
    conn.execute("INSERT INTO device VALUES(1,?)", [&device])?;
    conn.execute(
        "INSERT INTO volumes VALUES(?,'unit',?)",
        [&volume, &binding(slot)],
    )?;
    conn.execute(
        "INSERT INTO shares VALUES(?,?,?,1)",
        [&share, &volume, &binding(&root)],
    )?;
    drop(conn);
    let engine = Engine::open(tmp.path())?;
    assert_eq!(engine.schema_version(), 3);
    assert_eq!(engine.device_id()?.to_string(), device);
    assert_eq!(engine.volumes()?[0].id.to_string(), volume);
    assert_eq!(
        engine.metadata(share.parse()?, Path::new("intact"))?.bytes,
        4
    );
    assert!(engine.device_info()?.fingerprint.is_none());
    Ok(())
}

#[test]
fn missing_substituted_and_insecure_credentials_fail_closed() -> Test {
    let home = tempdir()?;
    let open = |name| Engine::open_profile(home.path(), Some(name), true);
    assert!(Engine::open_profile(home.path(), None, true).is_err());
    assert!(open("../escape").is_err());
    let key = |name: &str| {
        fs::read_dir(
            home.path()
                .join(".orbit-dev/profiles")
                .join(name)
                .join("credentials"),
        )
        .expect("credentials")
        .next()
        .expect("one")
        .expect("entry")
        .path()
    };
    let first = open("a")?.initialize_identity(false)?;
    let second = open("b")?.initialize_identity(false)?;
    assert_ne!(first.fingerprint, second.fingerprint);
    let a = open("a")?;
    assert_eq!(a.rename_device("New name")?.fingerprint, first.fingerprint);
    assert_eq!(a.device_id()?, first.device_id);
    let path = key("a");
    assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(matches!(a.device_info(), Err(Error::Credential)));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    fs::copy(key("b"), &path)?;
    assert!(matches!(
        a.initialize_identity(false),
        Err(Error::Credential)
    ));
    fs::remove_file(path)?;
    assert!(matches!(a.device_info(), Err(Error::Credential)));
    let fresh = a.initialize_identity(true)?;
    assert_ne!(fresh.device_id, first.device_id);
    assert_ne!(fresh.fingerprint, first.fingerprint);
    assert_eq!(open("b")?.device_info()?.fingerprint, second.fingerprint);
    Ok(())
}
