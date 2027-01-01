-- v5. Only the destination records job history. Do not cascade an old
-- observation when someone removes a live share, pairing or registration.
CREATE TABLE job_snapshots (
    job_id TEXT PRIMARY KEY REFERENCES jobs(id),
    from_share TEXT, from_volume TEXT, to_volume TEXT,
    direction TEXT NOT NULL CHECK(direction IN ('local','download','upload','direct'))
) STRICT;
CREATE TABLE history_events (
    sequence INTEGER PRIMARY KEY,
    job_id TEXT NOT NULL REFERENCES jobs(id),
    item_id TEXT REFERENCES transfer_items(id),
    attempt INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('legacy','accepted','started','settled','interrupted','control','item')),
    outcome TEXT NOT NULL, at INTEGER NOT NULL DEFAULT (unixepoch()),
    reason TEXT, dst TEXT, size INTEGER,
    read_bytes INTEGER, written INTEGER, network_received INTEGER
) STRICT;
CREATE INDEX events_by_job ON history_events(job_id,sequence);
CREATE INDEX job_timeline ON history_events(job_id,sequence) WHERE item_id IS NULL;
CREATE INDEX item_timeline ON history_events(item_id,sequence) WHERE item_id IS NOT NULL;
CREATE UNIQUE INDEX one_item_success ON history_events(item_id)
    WHERE item_id IS NOT NULL AND outcome='completed';
CREATE INDEX transfer_job_page ON transfer_items(job);
CREATE INDEX jobs_created ON jobs(created);
CREATE INDEX jobs_by_source ON jobs(source);
CREATE INDEX jobs_by_destination ON jobs(destination);
CREATE INDEX snapshots_by_from_share ON job_snapshots(from_share);
CREATE INDEX snapshots_by_source_volume ON job_snapshots(from_volume);
CREATE INDEX snapshots_by_destination_volume ON job_snapshots(to_volume);
CREATE INDEX snapshots_by_direction ON job_snapshots(direction);

-- Preserve existing jobs as one legacy observation each. Their original
-- attempts cannot be reconstructed. A current route is no historical proof.
CREATE VIEW job_inputs AS
SELECT id AS job_id, CASE WHEN json_valid(spec) THEN json_extract(spec,'$.from_share') END AS from_share,
       CASE WHEN source='' THEN 'local' WHEN actor='' THEN 'download'
            WHEN actor=source THEN 'upload' ELSE 'direct' END AS direction
FROM jobs;
INSERT INTO job_snapshots(job_id,from_share,direction)
SELECT job_id,from_share,direction FROM job_inputs;
INSERT INTO history_events(job_id,attempt,kind,outcome,at,reason,size,read_bytes,written,network_received)
SELECT id,attempts,'legacy',state,updated,reason,total,read_bytes,written,network_received FROM jobs;

-- A v4 publication attests its original destination volume even after the
-- share is gone. Leave the snapshot unset if the evidence disagrees.
UPDATE job_snapshots AS snapshot SET to_volume=observed.volume
FROM (SELECT i.job, min(l.volume_id) volume FROM catalog_publications p
      JOIN catalog_locations l ON l.id=p.location_id JOIN transfer_items i ON i.id=p.item_id
      GROUP BY i.job HAVING min(l.volume_id)=max(l.volume_id)) observed
WHERE snapshot.job_id=observed.job;

CREATE TRIGGER history_accept AFTER INSERT ON jobs BEGIN
    INSERT INTO job_snapshots(job_id,from_share,direction,from_volume,to_volume)
    SELECT job_id,from_share,direction,
           CASE WHEN NEW.source='' THEN (SELECT volume FROM shares WHERE id=from_share) END,
           (SELECT volume FROM shares WHERE id=NEW.destination)
    FROM job_inputs WHERE job_id=NEW.id;
    INSERT INTO history_events(job_id,attempt,kind,outcome,at)
    VALUES(NEW.id,NEW.attempts,'accepted',NEW.state,NEW.created);
END;
-- Never fire on byte counters, ETA, polling or item progress triggers.
CREATE TRIGGER history_state AFTER UPDATE OF state ON jobs WHEN OLD.state<>NEW.state BEGIN
    INSERT INTO history_events(job_id,attempt,kind,outcome,reason,size,read_bytes,written,network_received)
    VALUES(NEW.id,NEW.attempts,
      CASE WHEN NEW.state='running' THEN 'started'
           WHEN NEW.reason='executor interrupted' THEN 'interrupted'
           ELSE 'settled' END,
      NEW.state,NEW.reason,NEW.total,NEW.read_bytes,NEW.written,NEW.network_received);
END;
CREATE TRIGGER history_control AFTER INSERT ON controls BEGIN
    INSERT INTO history_events(job_id,attempt,kind,outcome)
    SELECT id,attempts,'control',json_extract(NEW.command,'$[0]') FROM jobs WHERE id=NEW.job;
END;
-- Successful paths remain immutable in transfer_items. Keep a separate
-- snapshot only where a retry may choose a different destination.
CREATE TRIGGER history_item AFTER UPDATE OF state ON transfer_items
WHEN OLD.state<>NEW.state AND (NEW.state IN ('completed','failed','skipped')
    OR (OLD.state='failed' AND NEW.state='queued'))
BEGIN
    INSERT INTO history_events(job_id,item_id,attempt,kind,outcome,reason,dst,size)
    SELECT id,NEW.id,attempts,'item',CASE WHEN NEW.state='queued' THEN 'retry' ELSE NEW.state END,
        NEW.reason,CASE WHEN NEW.state!='completed' THEN NEW.dst END,
        CASE WHEN NEW.version IS NOT NULL THEN NEW.size END
    FROM jobs WHERE id=NEW.job
    ON CONFLICT(item_id) WHERE item_id IS NOT NULL AND outcome='completed' DO NOTHING;
END;
PRAGMA user_version=5;
