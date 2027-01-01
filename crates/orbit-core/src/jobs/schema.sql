-- The device may be reset and shares may be revoked. Keep their old IDs for
-- audit and fail closed on a revision mismatch instead of cascading deletion.
CREATE TABLE jobs (
    id TEXT PRIMARY KEY, spec TEXT NOT NULL, owner TEXT NOT NULL,
    actor TEXT NOT NULL, epoch TEXT NOT NULL, authority TEXT NOT NULL,
    source TEXT NOT NULL, destination TEXT NOT NULL, policy TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN
        ('queued','running','paused','waiting_network','waiting_storage','waiting_authorization',
         'conflict','failed','partial','cancelled','completed')),
    intent TEXT CHECK(intent IN ('paused','cancelled')), reason TEXT,
    created INTEGER NOT NULL DEFAULT (unixepoch()), updated INTEGER NOT NULL DEFAULT (unixepoch()),
    due INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
    retries INTEGER NOT NULL DEFAULT 0, reserved INTEGER NOT NULL DEFAULT 0,
    speed INTEGER NOT NULL DEFAULT 0, read_bytes INTEGER NOT NULL DEFAULT 0,
    network_received INTEGER NOT NULL DEFAULT 0, written INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL DEFAULT 0 CHECK(total BETWEEN 0 AND 1099511627776),
    checkpointed INTEGER NOT NULL DEFAULT 0, verified INTEGER NOT NULL DEFAULT 0,
    items INTEGER NOT NULL DEFAULT 0 CHECK(items BETWEEN 0 AND 250000),
    completed INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0, current_item TEXT
) STRICT;
CREATE INDEX runnable ON jobs(state,due);
CREATE INDEX actor_jobs ON jobs(actor,created);
CREATE TABLE transfer_items (
    id TEXT PRIMARY KEY, job TEXT NOT NULL REFERENCES jobs(id),
    src TEXT NOT NULL, dst TEXT NOT NULL, parent TEXT, binding TEXT,
    state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN
        ('queued','publishing','listing','completed','failed','skipped')),
    reason TEXT, version TEXT, directory INTEGER NOT NULL DEFAULT 0,
    size INTEGER NOT NULL DEFAULT 0, offset INTEGER NOT NULL DEFAULT 0,
    digest TEXT, cursor INTEGER NOT NULL DEFAULT 0,
    updated INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(job,src), CHECK(offset BETWEEN 0 AND size)
) STRICT;
CREATE INDEX work ON transfer_items(job,state);
-- Maintain progress in the same transaction as the item. Polling should
-- not rescan a quarter million rows or block the next checkpoint.
CREATE TRIGGER count_items AFTER INSERT ON transfer_items BEGIN
    UPDATE jobs SET items=items+1, failed=failed+(NEW.state='failed') WHERE id=NEW.job;
END;
CREATE TRIGGER progress AFTER UPDATE ON transfer_items BEGIN
    UPDATE jobs SET total=total+NEW.size-OLD.size,
        checkpointed=checkpointed+NEW.offset-OLD.offset,
        verified=verified+NEW.size*(NEW.state='completed')-OLD.size*(OLD.state='completed'),
        completed=completed+(NEW.state='completed')-(OLD.state='completed'),
        failed=failed+(NEW.state='failed')-(OLD.state='failed'),
        skipped=skipped+(NEW.state='skipped')-(OLD.state='skipped'),
        updated=unixepoch() WHERE id=NEW.job;
END;
CREATE TABLE controls (
    job TEXT NOT NULL REFERENCES jobs(id), actor TEXT NOT NULL, request TEXT NOT NULL,
    command TEXT NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(job,actor,request)
) STRICT;
CREATE TABLE routes (
    peer TEXT PRIMARY KEY REFERENCES peers(fingerprint) ON DELETE CASCADE,
    epoch TEXT NOT NULL, address TEXT NOT NULL, lan INTEGER NOT NULL
) STRICT;
CREATE TABLE traffic (singleton INTEGER PRIMARY KEY CHECK(singleton=1),sent INTEGER NOT NULL) STRICT;
INSERT INTO traffic VALUES(1,0);
PRAGMA user_version=3;
