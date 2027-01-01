//! Explicit, bounded verification of catalog observations. This module never
//! discovers files: every filesystem open starts from a currently authorized
//! share and a catalogued or caller supplied relative path.
use super::hash_file::{cancelled, hash_open, open_relative};
use super::*;
use rusqlite::types::Value as Sql;
use std::{path::Path, sync::atomic::AtomicBool};

const BATCH_SIZE: usize = 128;
const DETAIL_LIMIT: usize = 100;

#[derive(Clone, Debug)]
pub enum VerifySelection {
    Locations(Vec<String>),
    Content(String),
    Share(ShareId),
}

#[derive(Clone)]
struct Head {
    sequence: i64,
    location_id: String,
    share_id: String,
    volume_id: String,
    relative_path: Vec<u8>,
    binding: String,
    size: i64,
    digest: Vec<u8>,
}

fn status(error: &Error) -> &'static str {
    match error {
        Error::Missing => "missing",
        Error::Unavailable => "offline",
        Error::Denied | Error::InvalidPath => "denied",
        Error::Changed => "modified_during_verification",
        Error::Io(_) => "unreadable",
        Error::Duplicate | Error::Corrupt => "ambiguous",
        _ => "unreadable",
    }
}

fn verify_head(
    e: &Engine,
    head: &Head,
    stop: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<&'static str> {
    let path = Path::new(std::str::from_utf8(&head.relative_path).map_err(|_| Error::InvalidPath)?);
    let share: ShareId = head.share_id.parse().map_err(|_| Error::Schema)?;
    let (current_volume, _) = db::authorize(&e.conn, share, false)?;
    if current_volume.to_string() != head.volume_id {
        return Ok("denied");
    }
    let (mut file, parent, leaf) = open_relative(e, share, path)?;
    let before = crate::copy::Snapshot::of(&file)?;
    if !head
        .binding
        .rsplit_once('/')
        .is_some_and(|(_, binding)| fs::binding(&file).is_ok_and(|actual| actual == binding))
        || before.len != u64::try_from(head.size).map_err(|_| Error::Schema)?
    {
        return Ok("changed");
    }
    let (observed, size) = hash_open(&mut file, stop, &mut progress)?;
    let after = crate::copy::Snapshot::of(&file)?;
    let names = fs::components(path)?;
    let (_, dirs) = names.split_last().ok_or(Error::InvalidPath)?;
    // A share can be revoked or rebound while the file is being read. Check
    // the grant and its root binding again before accepting the observation.
    let (final_volume, _) = db::authorize(&e.conn, share, false)?;
    let final_root = e.root(share, false)?;
    if final_volume.to_string() != head.volume_id {
        return Ok("denied");
    }
    let final_parent = match fs::descend(final_root, dirs) {
        Ok(parent) => parent,
        Err(Error::Missing | Error::Denied | Error::InvalidPath) => {
            return Ok("modified_during_verification");
        }
        Err(error) => return Err(error),
    };
    let reopened = match fs::regular(&final_parent, &leaf) {
        Ok(file) => file,
        Err(Error::Missing | Error::Denied | Error::InvalidPath) => {
            return Ok("modified_during_verification");
        }
        Err(error) => return Err(error),
    };
    if fs::binding(&parent)? != fs::binding(&final_parent)? {
        return Ok("modified_during_verification");
    }
    let final_snapshot = crate::copy::Snapshot::of(&reopened)?;
    if before != after
        || before != final_snapshot
        || !head.binding.rsplit_once('/').is_some_and(|(_, binding)| {
            fs::binding(&reopened).is_ok_and(|actual| actual == binding)
        })
    {
        return Ok("modified_during_verification");
    }
    if size != head.size as u64 || head.digest.as_slice() != observed.as_bytes() {
        return Ok("changed");
    }
    Ok("verified")
}

impl Engine {
    /// One reader, bounded pages and a fixed upper publication sequence. No
    /// SQLite statement or lock spans a filesystem read or progress callback.
    pub fn verify_catalog(
        &self,
        selection: VerifySelection,
        stop: &AtomicBool,
        mut progress: impl FnMut(&Value),
    ) -> Result<Value> {
        cancelled(stop)?;
        let (predicate, parameter) = match selection {
            VerifySelection::Locations(mut ids) => {
                if ids.is_empty() || ids.len() > 1000 {
                    return Err(Error::Limit);
                }
                ids.sort_unstable();
                ids.dedup();
                if ids.iter().any(|s| Uuid::parse_str(s).is_err()) {
                    return Err(Error::InvalidId);
                }
                let list = encode(&ids)?;
                let n:i64=self.conn.query_row("SELECT count(*) FROM catalog_authorized WHERE location_id IN (SELECT value FROM json_each(?))",[&list],|r|r.get(0))?;
                if n != ids.len() as i64 {
                    return Err(Error::Denied);
                }
                (
                    "location_id IN (SELECT value FROM json_each(?))",
                    Sql::Text(list),
                )
            }
            VerifySelection::Content(digest) => (
                "content_id IN (SELECT id FROM content_objects WHERE algorithm='blake3-256' AND digest=?)",
                Sql::Blob(history::digest(&digest)?.as_bytes().to_vec()),
            ),
            VerifySelection::Share(share) => {
                db::authorize(&self.conn, share, false)?;
                ("share_id=?", Sql::Text(share.to_string()))
            }
        };
        let end: i64 = self.conn.query_row(
            "SELECT coalesce(max(sequence),0) FROM catalog_publications",
            [],
            |r| r.get(0),
        )?;
        let sql = format!(
            "SELECT sequence,location_id,share_id,volume_id,relative_path,binding,size,digest
            FROM catalog_authorized WHERE sequence>? AND sequence<=? AND {predicate}
            ORDER BY sequence LIMIT {BATCH_SIZE}"
        );
        let mut after = 0;
        let mut checked = 0;
        let mut counts = std::collections::BTreeMap::<String, u64>::new();
        let mut details = Vec::new();
        loop {
            cancelled(stop)?;
            // Another explicit verifier may finish while this page is being
            // hashed. Never overwrite its newer evidence with a delayed batch.
            let prior_check: i64 = self.conn.query_row(
                "SELECT coalesce(max(sequence),0) FROM location_checks",
                [],
                |r| r.get(0),
            )?;
            let batch = {
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(params![after, end, parameter], |r| {
                    Ok(Head {
                        sequence: r.get(0)?,
                        location_id: r.get(1)?,
                        share_id: r.get(2)?,
                        volume_id: r.get(3)?,
                        relative_path: r.get(4)?,
                        binding: r.get(5)?,
                        size: r.get(6)?,
                        digest: r.get(7)?,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            if batch.is_empty() {
                break;
            }
            let mut results = Vec::with_capacity(batch.len());
            for head in &batch {
                cancelled(stop)?;
                after = head.sequence;
                let outcome = match verify_head(self, head, stop, |bytes| {
                    progress(
                        &json!({"location_id":head.location_id,"bytes":bytes,"total":head.size,"checked":checked}),
                    )
                }) {
                    Ok(v) => v,
                    Err(err @ (Error::Cancelled | Error::Database(_) | Error::Schema)) => {
                        return Err(err);
                    }
                    Err(Error::Unavailable) => match self
                        .volumes()?
                        .iter()
                        .find(|v| v.id.to_string() == head.volume_id)
                        .map(|v| v.state)
                    {
                        Some(
                            crate::AttachmentState::Unrecognized
                            | crate::AttachmentState::Corrupt
                            | crate::AttachmentState::Duplicate,
                        ) => "ambiguous",
                        Some(crate::AttachmentState::Inaccessible) => "unreadable",
                        _ => "offline",
                    },
                    Err(err) => status(&err),
                };
                cancelled(stop)?;
                let at: i64 = self
                    .conn
                    .query_row("SELECT unixepoch()", [], |r| r.get(0))?;
                results.push((head, outcome, at));
                progress(
                    &json!({"location_id":head.location_id,"result":outcome,"checked":checked+results.len()}),
                );
            }
            // Revalidate the grant and head under the short writer lock.
            // Interruption discards at most one uncommitted page of checks.
            cancelled(stop)?;
            let tx = self.writer()?;
            for (head, mut outcome, at) in results {
                let written = tx
                    .prepare_cached(
                        "INSERT INTO location_checks(publication,result,checked_at)
                    SELECT sequence,?,? FROM catalog_authorized WHERE sequence=? AND location_id=?
                    AND NOT EXISTS(SELECT 1 FROM location_checks WHERE publication=? AND sequence>?)",
                    )?
                    .execute(params![outcome, at, head.sequence, head.location_id,head.sequence,prior_check])?;
                if written == 0 {
                    outcome = "superseded_or_denied";
                }
                checked += 1;
                *counts.entry(outcome.into()).or_default() += 1;
                if details.len() < DETAIL_LIMIT {
                    details.push(
                        json!({"location_id":head.location_id,"result":outcome,"checked_at":at}),
                    );
                }
            }
            tx.commit()?;
        }
        Ok(
            json!({"checked":checked,"outcomes":counts,"details":details,"truncated":checked>DETAIL_LIMIT}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Access;
    use std::{fs as disk, sync::atomic::AtomicBool};

    fn sandbox(bytes: &[u8]) -> Result<(Engine, ShareId, tempfile::TempDir)> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open(home.path())?;
        let volume = e.register("verify", false)?.id;
        let share = e.grant(volume, Access::ReadWrite)?.id;
        let path = home
            .path()
            .join(".orbit-dev/slots/verify/files/selected.bin");
        disk::write(path, bytes)?;
        Ok((e, share, home))
    }

    #[test]
    fn explicit_hash_cancellation_is_observed_between_chunks() -> Result<()> {
        let bytes = vec![0x5a; 600 * 1024];
        let (e, share, _home) = sandbox(&bytes)?;
        let stop = AtomicBool::new(false);
        let result =
            super::hash_file::hash_file(&e, share, Path::new("selected.bin"), &stop, |_| {
                stop.store(true, std::sync::atomic::Ordering::Relaxed)
            });
        assert!(matches!(result, Err(Error::Cancelled)));
        Ok(())
    }

    #[test]
    fn explicit_hash_detects_replacement_during_progress_callback() -> Result<()> {
        let bytes = vec![0x33; 600 * 1024];
        let (e, share, home) = sandbox(&bytes)?;
        let stop = AtomicBool::new(false);
        let path = home
            .path()
            .join(".orbit-dev/slots/verify/files/selected.bin");
        let mut changed = false;
        let result =
            super::hash_file::hash_file(&e, share, Path::new("selected.bin"), &stop, |_| {
                if !changed {
                    let replacement = path.with_extension("replacement");
                    disk::write(&replacement, b"replacement").expect("write generated fixture");
                    disk::rename(replacement, &path).expect("replace generated fixture");
                    changed = true;
                }
            });
        assert!(matches!(result, Err(Error::Changed)));
        Ok(())
    }
}
