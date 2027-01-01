//! One snapshot, aggregated in SQLite. No per-file filesystem probes.
use super::{
    locations::{ELIGIBLE, PHYSICAL},
    *,
};
use crate::AttachmentState;

impl Engine {
    pub fn catalog_stats(&self, share: Option<ShareId>) -> Result<Value> {
        let attachments = self.volumes()?;
        let offline = attachments
            .iter()
            .filter(|v| v.state == AttachmentState::Disconnected)
            .map(|v| v.id)
            .collect::<Vec<_>>();
        let uncertain = attachments
            .iter()
            .filter(|v| {
                !matches!(
                    v.state,
                    AttachmentState::Mounted | AttachmentState::Disconnected
                )
            })
            .map(|v| v.id)
            .collect::<Vec<_>>();
        let _read = self.conn.unchecked_transaction()?;
        if let Some(id) = share {
            db::authorize(&self.conn, id, false)?;
        }
        let filter = if share.is_some() {
            "h.share_id=?3"
        } else {
            "?3 IS NULL"
        };
        // Count changed and missing heads separately. They cannot add copies
        // of earlier content, even when the latest check was inconclusive.
        let sql=format!("WITH objects AS (
           SELECT h.content_id,h.size,count(*) observations,
              count(DISTINCT CASE WHEN {ELIGIBLE} THEN {PHYSICAL} END) copies,
              count(DISTINCT CASE WHEN {ELIGIBLE} THEN h.volume_id END) volumes,
              sum(h.last_result!='verified') pending,
              sum(h.evidence='changed') changed,sum(h.evidence='missing') missing,
              sum(h.evidence='modified_during_verification') unstable,
              sum(h.last_result IN ('denied','unreadable')) inaccessible,
              sum(h.volume_id IN (SELECT value FROM json_each(?1))) offline,
              sum(h.volume_id IN (SELECT value FROM json_each(?2))) uncertain,
              max(h.checked_at) latest
           FROM catalog_state h WHERE {filter} GROUP BY h.content_id)
         SELECT json_object('as_of',unixepoch(),'last_check',max(latest),
             'known_locations',coalesce(sum(observations),0),'known_objects',count(*),
             'eligible_locations',coalesce(sum(copies),0),'unique_objects',count(*) FILTER(WHERE copies>0),
             'logical_bytes',coalesce(sum(copies*size),0),
             'unique_bytes',coalesce(sum(size) FILTER(WHERE copies>0),0),
             'redundant_logical_bytes',coalesce(sum((copies-1)*size) FILTER(WHERE copies>1),0),
             'single_location',count(*) FILTER(WHERE copies=1),
             'multiple_locations',count(*) FILTER(WHERE copies>1),
             'multiple_volumes',count(*) FILTER(WHERE volumes>1),
             'pending_verification',coalesce(sum(pending),0),
             'changed',coalesce(sum(changed),0),'missing',coalesce(sum(missing),0),
             'modified_during_verification',coalesce(sum(unstable),0),
             'inaccessible',coalesce(sum(inaccessible),0),
             'offline',coalesce(sum(offline),0),'uncertain_volume',coalesce(sum(uncertain),0))
         FROM objects");
        let data: String = self.conn.query_row(
            &sql,
            params![
                encode(&offline)?,
                encode(&uncertain)?,
                share.map(|s| s.to_string())
            ],
            |r| r.get(0),
        )?;
        let mut out: Value = serde_json::from_str(&data).map_err(|_| Error::Schema)?;
        out["share_id"] = json!(share);
        out["scope"] = json!(
            "Authorized latest observations on this device. Logical estimates include offline storage. File availability and backup protection are unknown."
        );
        Ok(out)
    }
}
