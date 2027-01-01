# Destination content catalog

Schema v4 is local to one profile. It adds three empty tables in the existing immediate migration transaction. The version advances only when that transaction commits. Preserve a consistent backup including SQLite sidecars before upgrade. Phase 3P binaries reject v4.

- `content_objects` uses a local integer join key. The portable identity is version 1, algorithm `blake3-256`, all 32 binary digest bytes and logical size in bytes. Names, timestamps, job IDs and devices do not affect equality. `first_observed_at` uses UTC Unix seconds.
- `catalog_locations` assigns a UUID to a volume UUID and an exact relative path byte sequence. The sandbox accepts UTF-8 paths today. Store bytes without absolute roots, normalization or case folding. A path can later refer to another file. Reusing a location implies no lineage.
- `catalog_publications` links the stable item UUID to content and location. Its sequence orders observations even within one second. The job supplies the destination device and share, initiator and source. The item retains its binding and path. The publication retains the observed file modification time and verification acceptance time. Volume and share removal must not cascade to this evidence.

Migration preserves old rows, including absent digests. A v3 digest can represent a directory cursor or a prefix. Even a completed file with a valid full digest can lack a reliable historical volume association after grant removal. No automatic backfill, filesystem walk or startup catalog scan is performed. Any later import must establish provenance explicitly.

Knowledge is scoped to this profile and may be stale. A digest proves neither ownership nor present access, existence or availability. No catalog wire operation, remote hash lookup, automatic replication, duplicate deletion or transfer skipping is provided.
