-- v4 adds only destination publication evidence. Older transfer_items.digest
-- also holds resumable prefixes and directory cursors. Never infer a complete
-- observation or a historical volume from a mutable share during migration.
CREATE TABLE content_objects (
    id INTEGER PRIMARY KEY,
    identity_version INTEGER NOT NULL DEFAULT 1 CHECK(identity_version=1),
    algorithm TEXT NOT NULL CHECK(algorithm='blake3-256'),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    size INTEGER NOT NULL CHECK(size>=0),
    first_observed_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(algorithm,digest,size,identity_version)
) STRICT;

-- A slot on a volume, independent of the host's current attachment or grants.
-- Store native relative bytes without case folding or Unicode normalization.
CREATE TABLE catalog_locations (
    id TEXT PRIMARY KEY,
    volume_id TEXT NOT NULL,
    relative_path BLOB NOT NULL CHECK(length(relative_path)>0),
    UNIQUE(volume_id,relative_path)
) STRICT;

-- The item UUID identifies one successful publication, even across retries.
-- Join the item and its job for file binding, owner and original share IDs.
-- Sequence breaks ties between observations in the same UTC second.
CREATE TABLE catalog_publications (
    sequence INTEGER PRIMARY KEY,
    item_id TEXT NOT NULL UNIQUE REFERENCES transfer_items(id),
    location_id TEXT NOT NULL REFERENCES catalog_locations(id),
    content_id INTEGER NOT NULL REFERENCES content_objects(id),
    modified_s INTEGER NOT NULL,
    verified_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE INDEX publications_by_location ON catalog_publications(location_id,sequence DESC);
CREATE INDEX publications_by_content ON catalog_publications(content_id,sequence DESC);
PRAGMA user_version=4;
