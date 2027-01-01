-- v6. Only the latest publication at a volume-relative path can contribute
-- to current estimates. Scope AFTER selecting the head so removing a grant
-- can never resurrect a superseded observation.
CREATE VIEW catalog_observations AS
SELECT p.sequence,p.item_id,p.location_id,p.content_id,p.modified_s,p.verified_at,
       l.volume_id,l.relative_path,c.digest,c.size,i.binding,i.job AS job_id,
       j.owner,j.destination AS share_id
FROM catalog_publications p JOIN catalog_locations l ON l.id=p.location_id
JOIN content_objects c ON c.id=p.content_id AND c.identity_version=1 AND c.algorithm='blake3-256'
JOIN transfer_items i ON i.id=p.item_id JOIN jobs j ON j.id=i.job;

CREATE VIEW catalog_heads AS
SELECT o.* FROM catalog_observations o
WHERE NOT EXISTS(SELECT 1 FROM catalog_publications newer
                 WHERE newer.location_id=o.location_id AND newer.sequence>o.sequence);

CREATE VIEW catalog_authorized AS
SELECT h.* FROM catalog_heads h JOIN shares s ON s.id=h.share_id AND s.volume=h.volume_id;

CREATE VIEW catalog_state AS
SELECT h.*, 'previously_verified' AS last_result, NULL AS checked_at,
       verified_at AS last_verified, 'previously_verified' AS evidence
FROM catalog_authorized h;
PRAGMA user_version=6;
