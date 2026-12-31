CREATE TABLE device (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    id TEXT NOT NULL UNIQUE
) STRICT;
CREATE TABLE volumes (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    binding TEXT NOT NULL UNIQUE
) STRICT;
CREATE TABLE shares (
    id TEXT PRIMARY KEY,
    volume TEXT NOT NULL UNIQUE REFERENCES volumes(id) ON DELETE CASCADE,
    binding TEXT NOT NULL,
    writable INTEGER NOT NULL CHECK (writable IN (0,1))
) STRICT;
PRAGMA application_id = 1330790996;
PRAGMA user_version = 1;
