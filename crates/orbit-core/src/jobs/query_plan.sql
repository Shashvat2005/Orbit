-- v8. Keep publications before the object lookup. Otherwise the algorithm
-- predicate can drive an index walk over every BLAKE3 object even for a
-- single digest. SQLite CROSS JOIN constrains join order. The ON condition
-- still selects exactly one identity by primary key.
DROP VIEW catalog_observations;
CREATE VIEW catalog_observations AS
SELECT p.sequence,p.item_id,p.location_id,p.content_id,p.modified_s,p.verified_at,
       l.volume_id,l.relative_path,c.digest,c.size,i.binding,i.job AS job_id,
       j.owner,j.destination AS share_id
FROM catalog_publications p JOIN catalog_locations l ON l.id=p.location_id
CROSS JOIN content_objects c ON c.id=p.content_id AND c.identity_version=1 AND c.algorithm='blake3-256'
JOIN transfer_items i ON i.id=p.item_id JOIN jobs j ON j.id=i.job;

PRAGMA user_version=8;
