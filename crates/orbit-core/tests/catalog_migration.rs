#![cfg(unix)]

use orbit_core::Engine;
use rusqlite::Connection;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::{TempDir, tempdir};

type Test = Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Result<TempDir, Box<dyn std::error::Error>> {
    let home = tempdir()?;
    let state = home.path().join(".orbit-dev");
    fs::create_dir(&state)?;
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
    let conn = Connection::open(state.join("catalog.sqlite3"))?;
    conn.execute_batch(include_str!("../src/schema.sql"))?;
    conn.execute_batch(include_str!("../src/network.sql"))?;
    conn.execute_batch(include_str!("../src/jobs/schema.sql"))?;
    conn.execute_batch(
        "INSERT INTO device(singleton,id) VALUES(1,'00000000-0000-4000-8000-000000000001');
         INSERT INTO jobs(id,spec,owner,actor,epoch,authority,source,destination,policy,state)
         VALUES('job-1','spec','owner','actor','epoch','authority','source','destination','policy','completed');
         INSERT INTO transfer_items(id,job,src,dst,state,size,offset,digest)
         VALUES('item-1','job-1','missing','missing','completed',4,4,NULL),
               ('item-2','job-1','hashed','hashed','completed',5,5,
                '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef');",
    )?;
    drop(conn);
    Ok(home)
}

fn database(home: &Path) -> Result<Connection, rusqlite::Error> {
    Connection::open(home.join(".orbit-dev/catalog.sqlite3"))
}

fn assert_legacy_data(conn: &Connection) -> Test {
    let job: (String, String, i64) = conn.query_row(
        "SELECT spec,state,items FROM jobs WHERE id='job-1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(job, ("spec".into(), "completed".into(), 2));
    let mut stmt =
        conn.prepare("SELECT id,src,dst,state,size,offset,digest FROM transfer_items ORDER BY id")?;
    let items = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        items,
        vec![
            (
                "item-1".into(),
                "missing".into(),
                "missing".into(),
                "completed".into(),
                4,
                4,
                None
            ),
            (
                "item-2".into(),
                "hashed".into(),
                "hashed".into(),
                "completed".into(),
                5,
                5,
                Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into())
            ),
        ]
    );
    Ok(())
}

fn assert_upgraded(home: &Path) -> Test {
    let engine = Engine::open(home)?;
    assert_eq!(engine.schema_version(), 8);
    let events = engine.history_inspect("job-1", 0, 10)?;
    assert_eq!(events["events"][0]["kind"], "legacy");
    assert!(events["events"][1].is_null());
    let history = engine.history(&orbit_core::HistoryQuery {
        limit: 10,
        ..Default::default()
    })?;
    assert!(
        history["items"]
            .as_array()
            .expect("history field")
            .iter()
            .all(|x| x["digest"].is_null())
    );
    drop(engine);
    let conn = database(home)?;
    assert_legacy_data(&conn)?;
    for table in [
        "content_objects",
        "catalog_locations",
        "catalog_publications",
    ] {
        let count: i64 =
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(count, 0, "{table} must not be backfilled");
    }
    Ok(())
}

#[test]
fn populated_v3_upgrade_preserves_jobs_without_backfill() -> Test {
    let home = fixture()?;
    assert_upgraded(home.path())?;
    assert_upgraded(home.path())?;
    Ok(())
}

#[test]
fn failed_upgrade_rolls_back_and_can_be_retried() -> Test {
    let home = fixture()?;
    let conn = database(home.path())?;
    conn.execute_batch("CREATE TABLE catalog_publications(conflict TEXT) STRICT;")?;
    drop(conn);
    assert!(Engine::open(home.path()).is_err());
    let conn = database(home.path())?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    assert_eq!(version, 3);
    assert_legacy_data(&conn)?;
    for table in ["content_objects", "catalog_locations"] {
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name=?",
            [table],
            |r| r.get(0),
        )?;
        assert_eq!(count, 0, "{table} survived a failed migration");
    }
    conn.execute_batch("DROP TABLE catalog_publications;")?;
    drop(conn);
    assert_upgraded(home.path())?;
    assert_upgraded(home.path())?;
    Ok(())
}

#[test]
fn content_identity_requires_a_full_binary_digest_and_size() -> Test {
    let home = fixture()?;
    let _engine = Engine::open(home.path())?;
    let conn = database(home.path())?;
    let mut insert = conn
        .prepare("INSERT INTO content_objects(algorithm,digest,size) VALUES('blake3-256',?,?)")?;
    let digest = *blake3::hash(b"").as_bytes();
    insert.execute(rusqlite::params![digest, 0])?;
    assert!(insert.execute(rusqlite::params![digest, 0]).is_err());
    assert!(insert.execute(rusqlite::params![&digest[..31], 0]).is_err());
    assert!(
        insert
            .execute(rusqlite::params!["a".repeat(32), 0])
            .is_err()
    );
    assert!(insert.execute(rusqlite::params![digest, -1]).is_err());
    // The size is part of the key even if two digest inputs coincide.
    insert.execute(rusqlite::params![digest, 1])?;
    Ok(())
}

#[test]
fn v4_history_uses_attested_volume_even_after_the_grant_disappears() -> Test {
    let home = fixture()?;
    let db = database(home.path())?;
    db.execute_batch(include_str!("../src/jobs/catalog.sql"))?;
    let digest = blake3::hash(b"test");
    db.execute(
        "INSERT INTO content_objects(id,algorithm,digest,size) VALUES(1,'blake3-256',?,4)",
        [digest.as_bytes()],
    )?;
    db.execute_batch(
        "INSERT INTO catalog_locations(id,volume_id,relative_path)
        VALUES('old-location','old-volume',CAST('missing' AS BLOB));
        INSERT INTO catalog_publications(item_id,location_id,content_id,modified_s)
        VALUES('item-1','old-location',1,123);",
    )?;
    drop(db);
    for _ in 0..2 {
        let e = Engine::open(home.path())?;
        let q = orbit_core::HistoryQuery {
            limit: 10,
            volume: Some("old-volume".into()),
            digest: Some(digest.to_hex().to_string()),
            ..Default::default()
        };
        assert_eq!(e.history(&q)?["items"][0]["item_id"], "item-1");
        assert_eq!(
            e.history_list(&q)?["jobs"][0]["destination_volume"],
            "old-volume"
        );
        assert_eq!(e.catalog_stats(None)?["known_locations"], 0);
        assert!(
            e.catalog_locate(digest.to_hex().as_str(), Default::default())?["locations"][0]
                .is_null()
        );
    }
    Ok(())
}
