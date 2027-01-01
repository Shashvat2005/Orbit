//! Read-only, destination-local catalog queries. An identity narrows an
//! already authorized result set. It never grants access to another share.
use super::{hash_file, history, *};
use rusqlite::types::Value as Sql;
use std::{os::unix::fs::MetadataExt, path::PathBuf, sync::atomic::AtomicBool};

#[derive(Clone, Copy, Debug)]
pub struct CatalogPage {
    pub share: Option<ShareId>,
    pub offset: u64,
    pub limit: u32,
    pub descending: bool,
    pub live: bool,
}

impl Default for CatalogPage {
    fn default() -> Self {
        Self {
            share: None,
            offset: 0,
            limit: 50,
            descending: true,
            live: false,
        }
    }
}
impl CatalogPage {
    fn order(self) -> &'static str {
        if self.descending { "DESC" } else { "ASC" }
    }
    fn scope(self, e: &Engine, args: &mut Vec<Sql>) -> Result<&'static str> {
        if let Some(id) = self.share {
            db::authorize(&e.conn, id, false)?;
            args.push(id.to_string().into());
            Ok(" AND h.share_id=?")
        } else {
            Ok("")
        }
    }
}

#[derive(Clone, Debug)]
pub enum ContentLookup {
    Digest(String),
    Item(String),
    File(ShareId, PathBuf),
}

fn matches_metadata(e: &Engine, row: &Value) -> Result<bool> {
    let field = |k: &str| row[k].as_str().ok_or(Error::Schema);
    let (file, _, _) =
        hash_file::open_relative(e, field("share_id")?.parse()?, Path::new(field("path")?))?;
    let metadata = file.metadata()?;
    let actual = fs::binding(&file)?;
    Ok(field("binding")?
        .rsplit_once('/')
        .is_some_and(|(_, v)| v == actual)
        && row["bytes"] == metadata.len()
        && row["modified_s"] == metadata.mtime())
}

impl Engine {
    fn location_page(
        &self,
        filter: &str,
        mut args: Vec<Sql>,
        page: CatalogPage,
        archive: bool,
    ) -> Result<Value> {
        let scope = page.scope(self, &mut args)?;
        let (from, result) = if archive {
            (
                "catalog_checked h",
                "CASE WHEN EXISTS(SELECT 1 FROM catalog_publications p WHERE p.location_id=h.location_id AND p.sequence>h.sequence) THEN 'superseded' ELSE h.last_result END",
            )
        } else {
            ("catalog_state h", "h.last_result")
        };
        let sql = format!(
            "SELECT json_object('location_id',h.location_id,'item_id',h.item_id,
          'job_id',h.job_id,'device_id',h.owner,'volume_id',h.volume_id,'share_id',h.share_id,
          'path',cast(h.relative_path AS TEXT),'binding',h.binding,'modified_s',h.modified_s,
          'algorithm','blake3-256','digest',lower(hex(h.digest)),'bytes',h.size,
          'first_observed_at',(SELECT old.verified_at FROM catalog_publications old
              JOIN transfer_items oi ON oi.id=old.item_id JOIN jobs oj ON oj.id=oi.job
              WHERE old.location_id=h.location_id AND oj.destination=h.share_id ORDER BY old.sequence LIMIT 1),
          'published_at',h.verified_at,'last_verified',h.last_verified,
          'checked_at',h.checked_at,'last_result',{result},
          'evidence',h.evidence) FROM {from} WHERE {filter}{scope} ORDER BY h.sequence {}",
            page.order()
        );
        let mut out = history::page(self, "locations", &sql, args, page.offset, page.limit)?;
        let attachments = self.volumes()?;
        let device = self.device_id()?.to_string();
        for row in out["locations"].as_array_mut().ok_or(Error::Schema)? {
            let volume = attachments
                .iter()
                .find(|v| row["volume_id"] == v.id.to_string());
            row["volume_state"] = json!(volume.map(|v| v.state));
            row["slot"] = json!(volume.and_then(|v| v.slot.as_deref()));
            row["device_state"] = json!(if row["device_id"] == device {
                "local"
            } else {
                "historical"
            });
            row["file_state"] = json!(if row["last_result"] == "superseded" {
                "superseded"
            } else if !page.live {
                "unknown"
            } else {
                match matches_metadata(self, row) {
                    Ok(true) => "metadata_matches",
                    Ok(false) => "changed",
                    Err(Error::Missing) => "missing",
                    Err(Error::Duplicate | Error::Corrupt) => "ambiguous",
                    Err(Error::Unavailable) => "offline",
                    Err(Error::Denied) => "denied",
                    Err(_) => "unreadable",
                }
            });
            row.as_object_mut().ok_or(Error::Schema)?.remove("binding");
        }
        out["scope"] = json!("local authorized publications");
        Ok(out)
    }

    pub fn catalog_inspect(&self, id: &str, page: CatalogPage) -> Result<Value> {
        let rows = self.location_page(
            "h.location_id=?",
            vec![id.to_owned().into()],
            CatalogPage {
                limit: 1,
                offset: 0,
                ..page
            },
            false,
        )?;
        if rows["locations"][0].is_null() {
            return Err(Error::Missing);
        }
        Ok(rows["locations"][0].clone())
    }

    pub fn catalog_locate(&self, value: &str, page: CatalogPage) -> Result<Value> {
        self.location_page("h.content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=?)",
            vec![Sql::Blob(history::digest(value)?.as_bytes().to_vec())],page,false)
    }

    pub fn catalog_lookup(
        &self,
        input: ContentLookup,
        page: CatalogPage,
        stop: &AtomicBool,
    ) -> Result<Value> {
        let (digest, size) = match input {
            ContentLookup::Digest(value) => (history::digest(&value)?, None),
            ContentLookup::File(share, path) => {
                if page.share.is_some_and(|id| id != share) {
                    return Err(Error::Denied);
                }
                let (digest, size) = hash_file::hash_file(self, share, &path, stop, |_| {})?;
                (digest, Some(size))
            }
            ContentLookup::Item(id) => {
                let mut args = vec![id.into()];
                let scope = page.scope(self, &mut args)?;
                let sql = format!(
                    "SELECT h.digest,h.size FROM catalog_observations h JOIN shares s
                    ON s.id=h.share_id AND s.volume=h.volume_id WHERE h.item_id=?{scope}"
                );
                let (bytes, size): ([u8; 32], i64) = self
                    .conn
                    .query_row(&sql, rusqlite::params_from_iter(args), |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?
                    .ok_or(Error::Missing)?;
                (
                    blake3::Hash::from_bytes(bytes),
                    Some(size.try_into().map_err(|_| Error::Schema)?),
                )
            }
        };
        let mut args = vec![Sql::Blob(digest.as_bytes().to_vec())];
        let filter = if let Some(n) = size {
            args.push(Sql::Integer(n.try_into().map_err(|_| Error::Limit)?));
            "h.content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=? AND size=?)"
        } else {
            "h.content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=?)"
        };
        let mut group_args = args.clone();
        let scope = page.scope(self, &mut group_args)?;
        let sql = format!(
            "SELECT count(*),coalesce(sum(copies),0),coalesce(sum((copies-1)*size),0)
             FROM (SELECT h.content_id,h.size,count(DISTINCT {PHYSICAL}) copies
             FROM catalog_state h WHERE {filter} AND {ELIGIBLE}{scope} GROUP BY h.content_id)"
        );
        let (groups, copies, extra): (i64, i64, i64) =
            self.conn
                .query_row(&sql, rusqlite::params_from_iter(group_args), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        let mut out = self.location_page(filter, args, page, true)?;
        out["eligible_locations"] = json!(copies);
        out["has_duplicates"] = json!(copies > groups);
        out["redundant_logical_bytes"] = json!(extra);
        out["digest"] = json!(digest.to_hex().as_str());
        out["bytes"] = json!(size);
        out["algorithm"] = json!("blake3-256");
        Ok(out)
    }

    pub fn catalog_duplicates(&self, min_size: u64, page: CatalogPage) -> Result<Value> {
        let mut args = vec![Sql::Integer(min_size.try_into().map_err(|_| Error::Limit)?)];
        let scope = page.scope(self, &mut args)?;
        // The stage prefix is unique per transfer. Only the final dev:ino
        // suffix is physical evidence, scoped to a stable volume UUID.
        let sql=format!("SELECT json_object('algorithm','blake3-256','digest',lower(hex(digest)),
            'bytes',size,'known_locations',copies,'verified_locations',verified,
            'recently_verified_24h',recent,'accessible_locations',NULL,
            'volume_count',volumes,'example_volume',volume_id,'example_device',owner,
            'last_verified',latest,'redundant_logical_bytes',(copies-1)*size)
          FROM (SELECT h.content_id,h.digest,h.size,min(h.owner) owner,min(h.volume_id) volume_id,
             count(DISTINCT volume_id) volumes,max(last_verified) latest,
             count(DISTINCT {PHYSICAL}) copies,
             count(DISTINCT CASE WHEN last_result IN ('verified','previously_verified') THEN {PHYSICAL} END) verified,
             count(DISTINCT CASE WHEN last_verified>=unixepoch()-86400 AND last_result IN ('verified','previously_verified') THEN {PHYSICAL} END) recent
          FROM catalog_state h WHERE h.size>=? AND {ELIGIBLE}{scope}
          GROUP BY h.content_id HAVING copies>1 ORDER BY h.content_id {})",page.order());
        let mut out = history::page(self, "groups", &sql, args, page.offset, page.limit)?;
        out["scope"] = json!(
            "authorized last observations, including offline volumes. Logical estimates only"
        );
        Ok(out)
    }
}

pub(super) const PHYSICAL: &str = "h.volume_id||'/'||substr(h.binding,instr(h.binding,'/')+1)";
pub(super) const ELIGIBLE: &str = "h.evidence IN ('verified','previously_verified')";
