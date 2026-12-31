-- Only public credentials and random store references belong in this catalog.
ALTER TABLE device ADD COLUMN label TEXT NOT NULL DEFAULT 'Orbit';
CREATE TABLE identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    device_id TEXT NOT NULL UNIQUE REFERENCES device(id),
    account TEXT NOT NULL,
    test_store INTEGER NOT NULL CHECK(test_store IN (0,1)),
    cert BLOB NOT NULL CHECK(length(cert) BETWEEN 1 AND 2048)
) STRICT;
CREATE TABLE peers (
    fingerprint TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    cert BLOB NOT NULL CHECK(length(cert) BETWEEN 1 AND 2048),
    pairing TEXT NOT NULL UNIQUE,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1))
) STRICT;
CREATE TABLE grants (
    share TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL REFERENCES peers(fingerprint) ON DELETE CASCADE,
    writable INTEGER NOT NULL CHECK(writable IN (0,1)),
    revision TEXT NOT NULL,
    PRIMARY KEY(share,fingerprint)
) STRICT;
CREATE TABLE invitations (
    id TEXT PRIMARY KEY,
    role TEXT NOT NULL CHECK(role IN ('offer','join','approved','closed')),
    expires INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    cert BLOB CHECK(length(cert) BETWEEN 1 AND 2048),
    label TEXT
) STRICT;
CREATE TABLE listener (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    address TEXT NOT NULL,
    stop INTEGER NOT NULL CHECK(stop IN (0,1))
) STRICT;
PRAGMA user_version = 2;
