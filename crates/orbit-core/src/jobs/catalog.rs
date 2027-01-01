//! Destination-only publication evidence. Never call at a checkpoint or
//! from a verification helper. The caller owns the final writer transaction.
use super::{scheduler::Item, *};
use rusqlite::Transaction;
use std::{fs::Metadata, os::unix::fs::MetadataExt};

pub(super) struct VerifiedFile {
    digest: blake3::Hash,
    size: u64,
    modified: i64,
}

impl VerifiedFile {
    /// Compare the existing complete readback with the expected whole file.
    /// A range or a stored prefix alone cannot construct a publication.
    pub(super) fn check(
        metadata: &Metadata,
        size: u64,
        expected: blake3::Hash,
        readback: impl FnOnce() -> Result<blake3::Hash>,
    ) -> Result<Self> {
        if !metadata.is_file() || metadata.len() != size || expected != readback()? {
            return Err(Error::Verification);
        }
        Ok(Self {
            digest: expected,
            size,
            modified: metadata.mtime(),
        })
    }

    /// The intent and its durable offset must identify the exact verified
    /// file. Any error after rename leaves the intent for reconciliation.
    pub(super) fn complete(&self, tx: &Transaction<'_>, job: &Job, item: &Item) -> Result<()> {
        let _scope = profile::span("catalog_finish");
        let size = i64::try_from(self.size).map_err(|_| Error::Schema)?;
        let changed = tx
            .prepare_cached(
                "UPDATE transfer_items SET state='completed',updated=unixepoch()
             WHERE id=? AND job=? AND state='publishing' AND directory=0
               AND dst=? AND binding=? AND size=? AND offset=size AND digest=?",
            )?
            .execute(params![
                item.id,
                job.spec.id,
                item.dst,
                item.binding,
                size,
                self.digest.to_hex().as_str()
            ])?;
        if changed != 1 {
            return Err(Error::Schema);
        }

        let digest = self.digest.as_bytes();
        tx.prepare_cached(
            "INSERT INTO content_objects(algorithm,digest,size) VALUES('blake3-256',?,?)
             ON CONFLICT(algorithm,digest,size,identity_version) DO NOTHING",
        )?
        .execute(params![digest, size])?;

        // The share was revalidated under this same writer lock. Resolve its
        // stable volume UUID here, never from the slot name or an old grant.
        let share = job.spec.to_share.to_string();
        let path = item.dst.as_bytes();
        tx.prepare_cached(
            "INSERT INTO catalog_locations(id,volume_id,relative_path)
             SELECT ?,volume,? FROM shares WHERE id=? AND writable=1
             ON CONFLICT(volume_id,relative_path) DO NOTHING",
        )?
        .execute(params![uuid("")?, path, share])?;

        let inserted = tx
            .prepare_cached(
                "INSERT INTO catalog_publications(item_id,location_id,content_id,modified_s)
             SELECT ?,l.id,c.id,? FROM content_objects c, catalog_locations l
             JOIN shares s ON s.volume=l.volume_id
             WHERE s.id=? AND s.writable=1 AND l.relative_path=?
               AND c.algorithm='blake3-256' AND c.digest=? AND c.size=? AND c.identity_version=1
             ON CONFLICT(item_id) DO NOTHING",
            )?
            .execute(params![item.id, self.modified, share, path, digest, size])?;
        // Normal request replays never execute a completed item. If the same
        // observation is already present, preserve its original timestamp.
        if inserted != 1
            && !tx
                .prepare_cached(
                    "SELECT 1 FROM catalog_publications p
             JOIN catalog_locations l ON p.location_id=l.id
             JOIN shares s ON s.volume=l.volume_id
             JOIN content_objects c ON p.content_id=c.id
             WHERE p.item_id=? AND s.id=? AND s.writable=1 AND l.relative_path=?
               AND c.algorithm='blake3-256' AND c.digest=? AND c.size=? AND c.identity_version=1",
                )?
                .exists(params![item.id, share, path, digest, size])?
        {
            return Err(Error::Schema);
        }
        Ok(())
    }
}
