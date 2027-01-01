-- A failed attempt to read an offline volume cannot undo evidence that
-- the file changed. Keep the last decisive check independently.
CREATE TABLE location_checks (
    sequence INTEGER PRIMARY KEY,
    publication INTEGER NOT NULL REFERENCES catalog_publications(sequence),
    result TEXT NOT NULL CHECK(result IN ('verified','changed','missing','offline',
        'denied','unreadable','modified_during_verification','ambiguous')),
    checked_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE INDEX checks_by_publication ON location_checks(publication,sequence DESC);
CREATE INDEX confirmed_by_publication ON location_checks(publication,sequence DESC)
    WHERE result='verified';

DROP VIEW catalog_state;
CREATE VIEW catalog_checked AS
SELECT h.*,coalesce(c.result,'previously_verified') last_result,c.checked_at,
  coalesce((SELECT checked_at FROM location_checks
      WHERE publication=h.sequence AND result='verified' ORDER BY sequence DESC LIMIT 1),
      h.verified_at) last_verified,
  coalesce((SELECT result FROM location_checks WHERE publication=h.sequence
      AND result IN ('verified','missing','changed','modified_during_verification')
      ORDER BY sequence DESC LIMIT 1),'previously_verified') evidence
FROM catalog_observations h JOIN shares s ON s.id=h.share_id AND s.volume=h.volume_id
LEFT JOIN location_checks c ON c.sequence=(SELECT sequence FROM location_checks
      WHERE publication=h.sequence ORDER BY sequence DESC LIMIT 1);
CREATE VIEW catalog_state AS
SELECT h.* FROM catalog_checked h WHERE NOT EXISTS
  (SELECT 1 FROM catalog_publications newer
   WHERE newer.location_id=h.location_id AND newer.sequence>h.sequence);
PRAGMA user_version=7;
