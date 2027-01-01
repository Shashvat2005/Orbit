//! Fresh disposable SQLite metadata only. No user-supplied paths or files.
mod seed;
use orbit_core::{Access, CatalogPage, ContentLookup, Engine, HistoryQuery};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{error::Error, fs, sync::atomic::AtomicBool, time::Instant};
use uuid::Uuid;

type BenchResult<T> = Result<T, Box<dyn Error>>;

fn median(mut query: impl FnMut() -> orbit_core::Result<Value>, key: &str) -> BenchResult<f64> {
    let mut samples = Vec::new();
    for _ in 0..3 {
        let start = Instant::now();
        let result = query()?;
        samples.push(start.elapsed().as_secs_f64() * 1000.);
        if result[key].is_null() || result[key].as_array().is_some_and(Vec::is_empty) {
            return Err(format!("empty {key} result").into());
        }
    }
    samples.sort_by(f64::total_cmp);
    Ok(samples[1])
}

fn main() -> BenchResult<()> {
    let count: usize = std::env::args()
        .nth(1)
        .ok_or("expected record count")?
        .parse()?;
    if !matches!(count, 1000 | 10000 | 100000 | 1000000) {
        return Err("use 1000, 10000, 100000 or 1000000".into());
    }
    let home = tempfile::tempdir()?;
    let start = Instant::now();
    let mut e = Engine::open(home.path())?;
    let init = start.elapsed().as_secs_f64() * 1000.;
    let volume = e.register("generated", false)?.id;
    let share = e.grant(volume, Access::ReadWrite)?.id;
    let path = home.path().join(".orbit-dev/catalog.sqlite3");
    let mut db = Connection::open(&path)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;
       PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;
       PRAGMA checkpoint_fullfsync=ON; PRAGMA max_page_count=700000;
       PRAGMA wal_autocheckpoint=1000; PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    let empty = fs::metadata(&path)?.len();
    let start = Instant::now();
    seed::populate(
        &mut db,
        &e.device_id()?.to_string(),
        &share.to_string(),
        &volume.to_string(),
        count,
    )?;
    let seeded = start.elapsed().as_secs_f64();
    let wal = fs::metadata(path.with_extension("sqlite3-wal"))?.len();
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    drop(e);
    let start = Instant::now();
    let e = Engine::open(home.path())?;
    let reopen = start.elapsed().as_secs_f64() * 1000.;
    let mut tables = json!({});
    let mut indexes = 0i64;
    let mut stmt = db.prepare(
        "SELECT s.tbl_name,s.type,sum(d.pgsize)
        FROM dbstat d JOIN sqlite_schema s ON s.name=d.name GROUP BY s.tbl_name,s.type",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let bytes: i64 = row.get(2)?;
        if kind == "index" {
            indexes += bytes
        }
        tables[name][kind] = json!(bytes);
    }
    let mut plans = json!({});
    for (label, sql) in [
        (
            "recent",
            "SELECT j.id FROM jobs j JOIN job_snapshots s ON s.job_id=j.id ORDER BY j.created DESC,j.rowid DESC LIMIT 50",
        ),
        (
            "location",
            "SELECT * FROM catalog_state WHERE location_id='fixture' LIMIT 1",
        ),
        (
            "digest",
            "SELECT * FROM catalog_checked WHERE content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=zeroblob(32)) ORDER BY sequence DESC LIMIT 50",
        ),
        (
            "duplicates",
            "SELECT content_id,count(DISTINCT binding) n FROM catalog_state WHERE evidence='verified' GROUP BY content_id HAVING n>1 ORDER BY content_id DESC LIMIT 50",
        ),
        (
            "history_item",
            "SELECT sequence FROM history_events WHERE job_id='fixture' ORDER BY sequence LIMIT 50",
        ),
        (
            "stats",
            "SELECT content_id,count(DISTINCT volume_id) FROM catalog_state WHERE evidence='verified' GROUP BY content_id",
        ),
    ] {
        let mut query = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let rows = query
            .query_map([], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        plans[label] = json!(rows);
    }
    let page = CatalogPage::default();
    let recent = HistoryQuery {
        limit: 50,
        descending: true,
        ..Default::default()
    };
    let deep = HistoryQuery {
        offset: (count - 50) as u64,
        ..recent.clone()
    };
    let digest = blake3::hash(&(count as u64 / 4).to_le_bytes())
        .to_hex()
        .to_string();
    let location = Uuid::from_u128((3u128 << 120) | (count as u128 / 2)).to_string();
    let stop = AtomicBool::new(false);
    let mut ms = json!({"init":init,"reopen":reopen});
    ms["recent"] = json!(median(|| e.history_list(&recent), "jobs")?);
    ms["items"] = json!(median(|| e.history(&recent), "items")?);
    ms["deep"] = json!(median(|| e.history(&deep), "items")?);
    ms["digest"] = json!(median(
        || e.catalog_lookup(ContentLookup::Digest(digest.clone()), page, &stop),
        "locations"
    )?);
    ms["location"] = json!(median(
        || e.catalog_inspect(&location, page),
        "location_id"
    )?);
    ms["duplicates"] = json!(median(|| e.catalog_duplicates(0, page), "groups")?);
    ms["stats"] = json!(median(|| e.catalog_stats(None), "logical_bytes")?);
    let stats = e.catalog_stats(None)?;
    assert_eq!(stats["known_locations"], count);
    assert_eq!(stats["unique_objects"], count / 2);
    assert_eq!(stats["redundant_logical_bytes"], 4 * count);
    println!(
        "{}",
        json!({"count":count,"empty":empty,"main":fs::metadata(&path)?.len(),
        "wal":wal,"indexes":indexes,"tables":tables,"ms":ms,"plans":plans,"seed_seconds":seeded})
    );
    Ok(())
}
