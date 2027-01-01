//! Generated catalog metadata for bounded query and storage measurements.
use rusqlite::{Connection, params};
use std::error::Error;
use uuid::Uuid;

fn id(namespace: u128, index: usize) -> String {
    Uuid::from_u128((namespace << 120) | index as u128).to_string()
}

/// Populate an empty catalog without touching source or destination files.
pub fn populate(
    conn: &mut Connection,
    owner: &str,
    share: &str,
    volume: &str,
    count: usize,
) -> Result<(), Box<dyn Error>> {
    for start in (0..count).step_by(1000) {
        let end = count.min(start.saturating_add(1000));
        let job = id(1, start / 1000);
        let source = format!("source-{:08}", start / 1000);
        let destination = format!("destination-{:08}", start / 1000);
        let spec = serde_json::json!({
            "id": job, "source": null, "from_share": share, "from": source,
            "to_share": share, "to": destination, "policy": "fail", "rate": 0,
            "checkpoint": 4096
        })
        .to_string();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO jobs(id,spec,owner,actor,epoch,authority,source,destination,policy,attempts) \
             VALUES(?1,?2,?3,'','','[]','',?4,'\"fail\"',1)",
            params![job, spec, owner, share],
        )?;
        tx.execute("UPDATE jobs SET state='running' WHERE id=?1", [&job])?;
        {
            let mut item_insert = tx
                .prepare_cached("INSERT INTO transfer_items(id,job,src,dst) VALUES(?1,?2,?3,?4)")?;
            let mut item_finish = tx.prepare_cached(
                "UPDATE transfer_items SET state='completed',size=8,offset=8,digest=?1,\
                 version='synthetic',parent='1:1',binding=?2 WHERE id=?3",
            )?;
            let mut object_insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO content_objects(id,algorithm,digest,size) \
                 VALUES(?1,'blake3-256',?2,8)",
            )?;
            let mut location_insert = tx.prepare_cached(
                "INSERT INTO catalog_locations(id,volume_id,relative_path) VALUES(?1,?2,?3)",
            )?;
            let mut publication_insert = tx.prepare_cached(
                "INSERT INTO catalog_publications(item_id,location_id,content_id,modified_s) \
                 VALUES(?1,?2,?3,1700000000)",
            )?;
            for i in start..end {
                let item = id(2, i);
                let location = id(3, i);
                let stage = id(4, i);
                let src = format!("{source}/f{i:010}.bin");
                let dst = format!("{destination}/f{i:010}.bin");
                let binding = format!("{stage}/1:{}", i + 2);
                let token = u64::try_from(i / 2)?.to_le_bytes();
                let digest = blake3::hash(&token);
                let object_id = i64::try_from(i / 2 + 1)?;
                item_insert.execute(params![item, job, src, dst])?;
                object_insert.execute(params![object_id, digest.as_bytes().as_slice()])?;
                location_insert.execute(params![location, volume, dst.as_bytes()])?;
                item_finish.execute(params![digest.to_hex().to_string(), binding, item])?;
                publication_insert.execute(params![item, location, object_id])?;
            }
        }
        tx.execute(
            "UPDATE jobs SET state='completed',read_bytes=total,written=total WHERE id=?1",
            [&job],
        )?;
        tx.commit()?;
    }
    Ok(())
}
