//! Bounded, profile-local transfer history queries.
use crate::{Engine, Error, Result};
use rusqlite::{params_from_iter, types::Value as SqlValue};
use serde_json::{Value, json};

const MAX_PAGE: u32 = 100;

/// Filters for a deterministic page of item-level local history.
#[derive(Clone, Debug, Default)]
pub struct HistoryQuery {
    pub from: Option<i64>,
    pub until: Option<i64>,
    pub device: Option<String>,
    pub share: Option<String>,
    pub source_share: Option<String>,
    pub destination_share: Option<String>,
    pub volume: Option<String>,
    pub filename: Option<String>,
    pub extension: Option<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub job: Option<String>,
    pub direction: Option<String>,
    pub status: Option<String>,
    pub digest: Option<String>,
    pub descending: bool,
    pub limit: u32,
    pub offset: u64,
}

pub(super) fn digest(value: &str) -> Result<blake3::Hash> {
    blake3::Hash::from_hex(value.strip_prefix("blake3-256:").unwrap_or(value))
        .map_err(|_| Error::InvalidId)
}

// Column expressions and order clauses come from constants. Every value,
// including the page bounds, is bound separately from the SQL.
pub(super) fn page(
    e: &Engine,
    key: &str,
    sql: &str,
    args: Vec<SqlValue>,
    offset: u64,
    limit: u32,
) -> Result<Value> {
    bounded(
        e,
        key,
        &format!("{sql} LIMIT ? OFFSET ?"),
        args,
        offset,
        limit,
    )
}

fn bounded(
    e: &Engine,
    key: &str,
    sql: &str,
    mut args: Vec<SqlValue>,
    offset: u64,
    limit: u32,
) -> Result<Value> {
    if !(1..=MAX_PAGE).contains(&limit) || offset > i64::MAX as u64 - u64::from(limit) {
        return Err(Error::Limit);
    }
    args.extend([
        SqlValue::Integer((limit + 1).into()),
        SqlValue::Integer(offset as i64),
    ]);
    let mut stmt = e.conn.prepare(sql)?;
    let mut rows = stmt.query(params_from_iter(args))?;
    let mut data = Vec::<Value>::new();
    let mut next = None;
    while let Some(row) = rows.next()? {
        if data.len() == limit as usize {
            next = Some(offset + u64::from(limit));
            break;
        }
        let raw: String = row.get(0)?;
        data.push(serde_json::from_str(&raw).map_err(|_| Error::Schema)?);
    }
    Ok(json!({(key):data,"offset":offset,"next_offset":next}))
}

const JOB: &str = "jobs j JOIN job_snapshots s ON s.job_id=j.id";
const ITEM: &str = "transfer_items i LEFT JOIN catalog_publications p ON p.item_id=i.id
                 LEFT JOIN content_objects c ON c.id=p.content_id";
const CONTEXT:&str="'job_id',j.id,'operation','copy','direction',s.direction,'created_at',j.created,
 'created_utc',strftime('%Y-%m-%dT%H:%M:%SZ',j.created,'unixepoch'),
 'controller',coalesce(nullif(j.actor,''),j.owner),'source_device',coalesce(nullif(j.source,''),j.owner),
 'destination_device',j.owner,'source_share',s.from_share,'destination_share',j.destination,
 'source_volume',s.from_volume,'destination_volume',s.to_volume";
const SUMMARY:&str="'state',j.state,'reason',j.reason,'updated_at',j.updated,
 'src',CASE WHEN json_valid(j.spec) THEN json_extract(j.spec,'$.from') END,
 'dst',CASE WHEN json_valid(j.spec) THEN json_extract(j.spec,'$.to') END,
 'attempts',j.attempts,'items',j.items,'completed',j.completed,'failed',j.failed,'skipped',j.skipped,
 'bytes',j.total,'read_bytes',j.read_bytes,'written',j.written,'network_received',j.network_received,
 'verified_bytes',j.verified,'started_at',(SELECT at FROM history_events
 WHERE job_id=j.id AND item_id IS NULL AND kind='started' ORDER BY sequence LIMIT 1),
 'finished_at',CASE WHEN j.state IN ('completed','failed','cancelled','partial') THEN j.updated END";
const DETAIL: &str =
    "'item_id',i.id,'src',i.src,'dst',i.dst,'directory',i.directory,'job_state',j.state,
 'state',i.state,'reason',i.reason,'updated_at',i.updated,'bytes',i.size,'checkpointed',i.offset,
 'location_id',p.location_id,'verified_at',p.verified_at,'algorithm',c.algorithm,
 'digest',CASE WHEN c.id IS NOT NULL THEN lower(hex(c.digest)) END";

impl HistoryQuery {
    fn query(&self, e: &Engine, jobs: bool) -> Result<Value> {
        if matches!((self.from,self.until),(Some(a),Some(b)) if a>=b)
            || matches!((self.min_size,self.max_size),(Some(a),Some(b)) if a>b)
        {
            return Err(Error::Limit);
        }
        let mut filters = String::new();
        let mut args = vec![];
        for (test, value) in [("j.created>=?", self.from), ("j.created<?", self.until)] {
            if let Some(v) = value {
                filters.push_str(&format!(" AND {test}"));
                args.push(SqlValue::Integer(v));
            }
        }
        for (test, value) in [
            ("j.id=?", &self.job),
            ("s.direction=?", &self.direction),
            (
                "? IN (j.owner,nullif(j.actor,''),nullif(j.source,''))",
                &self.device,
            ),
            ("s.from_share=?", &self.source_share),
            ("j.destination=?", &self.destination_share),
            ("? IN (s.from_share,j.destination)", &self.share),
            ("? IN (s.from_volume,s.to_volume)", &self.volume),
        ] {
            if let Some(v) = value {
                filters.push_str(&format!(" AND {test}"));
                args.push(v.clone().into());
            }
        }
        if let Some(v) = &self.status {
            filters.push_str(if jobs {" AND (j.state=? OR EXISTS(SELECT 1 FROM history_events x WHERE x.job_id=j.id AND x.item_id IS NULL AND x.outcome=?))"}
            else {" AND (i.state=? OR EXISTS(SELECT 1 FROM history_events x WHERE x.item_id=i.id AND x.outcome=?) OR (j.state='cancelled' AND i.state IN ('queued','listing') AND j.state=?))"});
            args.extend(vec![SqlValue::Text(v.clone()); if jobs { 2 } else { 3 }]);
        }
        let mut items = String::new();
        for (test, value) in [("i.size>=?", self.min_size), ("i.size<=?", self.max_size)] {
            if let Some(v) = value {
                items.push_str(&format!(" AND {test}"));
                args.push(SqlValue::Integer(v.try_into().map_err(|_| Error::Limit)?));
            }
        }
        if let Some(v) = &self.filename {
            if v.is_empty() || v.contains('/') {
                return Err(Error::InvalidPath);
            }
            items.push_str(" AND (i.src=? OR substr(i.src,-length(?)-1)='/'||? OR i.dst=? OR substr(i.dst,-length(?)-1)='/'||?)");
            args.extend(vec![SqlValue::Text(v.clone()); 6]);
        }
        if let Some(v) = &self.extension {
            let v = v.strip_prefix('.').unwrap_or(v);
            if v.is_empty() || v.contains('/') {
                return Err(Error::InvalidPath);
            }
            items.push_str(" AND i.directory=0 AND (substr(i.src,-length(?)-1)='.'||? COLLATE NOCASE OR substr(i.dst,-length(?)-1)='.'||? COLLATE NOCASE)");
            args.extend(vec![SqlValue::Text(v.to_owned()); 4]);
        }
        if let Some(v) = &self.digest {
            items.push_str(" AND i.id IN (SELECT item_id FROM catalog_publications WHERE content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=?))");
            args.push(SqlValue::Blob(digest(v)?.as_bytes().to_vec()));
        }
        let order = if self.descending { "DESC" } else { "ASC" };
        // Resolve the rowid window before any joins for deep, unfiltered
        // pages. OFFSET is still linear, but we only expand the requested rows.
        if !jobs && filters.is_empty() && items.is_empty() && self.offset > 0 {
            return bounded(e,"items",&format!("SELECT json_object({CONTEXT},{DETAIL}) FROM {ITEM}
               JOIN jobs j ON j.id=i.job JOIN job_snapshots s ON s.job_id=j.id
               WHERE i.rowid IN (SELECT rowid FROM transfer_items ORDER BY rowid {order} LIMIT ? OFFSET ?)
               ORDER BY i.rowid {order}"),args,self.offset,self.limit);
        }
        let (key, sql) = if jobs {
            if !items.is_empty() {
                filters.push_str(&format!(
                    " AND EXISTS(SELECT 1 FROM {ITEM} WHERE i.job=j.id{items})"
                ));
            }
            (
                "jobs",
                format!(
                    "SELECT json_object({CONTEXT},{SUMMARY}) FROM {JOB} WHERE 1{filters} ORDER BY j.created {order}, j.rowid {order}"
                ),
            )
        } else {
            (
                "items",
                format!(
                    "SELECT json_object({CONTEXT},{DETAIL}) FROM {ITEM} JOIN jobs j ON j.id=i.job JOIN job_snapshots s ON s.job_id=j.id WHERE 1{filters}{items} ORDER BY i.rowid {order}"
                ),
            )
        };
        page(e, key, &sql, args, self.offset, self.limit)
    }
}

impl Engine {
    pub fn history_list(&self, query: &HistoryQuery) -> Result<Value> {
        let mut out = query.query(self, true)?;
        for job in out["jobs"].as_array_mut().ok_or(Error::Schema)? {
            let elapsed = job["started_at"]
                .as_i64()
                .zip(job["finished_at"].as_i64())
                .and_then(|(start, end)| end.checked_sub(start))
                .filter(|&n| n >= 0);
            job["elapsed_seconds"] = json!(elapsed);
        }
        Ok(out)
    }
    pub fn history(&self, query: &HistoryQuery) -> Result<Value> {
        query.query(self, false)
    }

    pub fn history_inspect(&self, id: &str, offset: u64, limit: u32) -> Result<Value> {
        let _read = self.conn.unchecked_transaction()?;
        let mut jobs = self.history_list(&HistoryQuery {
            job: Some(id.into()),
            limit: 1,
            ..Default::default()
        })?;
        if jobs["jobs"][0].is_null() {
            return Err(Error::Missing);
        }
        let mut out = page(
            self,
            "events",
            "SELECT json_object('sequence',x.sequence,'kind',x.kind,'attempt',x.attempt,
          'outcome',x.outcome,'at',x.at,'at_utc',strftime('%Y-%m-%dT%H:%M:%SZ',x.at,'unixepoch'),'reason',x.reason,'bytes',x.size,'item_id',x.item_id,
          'src',i.src,'dst',coalesce(x.dst,i.dst),'read_bytes',x.read_bytes,
          'written',x.written,'network_received',x.network_received)
          FROM history_events x LEFT JOIN transfer_items i ON i.id=x.item_id
          WHERE x.job_id=? ORDER BY x.sequence",
            vec![id.to_owned().into()],
            offset,
            limit,
        )?;
        out["job"] = jobs["jobs"][0].take();
        Ok(out)
    }
}
