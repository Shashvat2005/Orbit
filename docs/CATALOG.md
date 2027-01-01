# Destination content catalog

Schema v4 is local to one profile. It adds three empty tables in the existing immediate migration transaction. The version advances only when that transaction commits. Preserve a consistent backup including SQLite sidecars before upgrade. Phase 3P binaries reject v4.

- `content_objects` uses a local integer join key. The portable identity is version 1, algorithm `blake3-256`, all 32 binary digest bytes and logical size in bytes. Names, timestamps, job IDs and devices do not affect equality. `first_observed_at` uses UTC Unix seconds.
- `catalog_locations` assigns a UUID to a volume UUID and an exact relative path byte sequence. The sandbox accepts UTF-8 paths today. Store bytes without absolute roots, normalization or case folding. A path can later refer to another file. Reusing a location implies no lineage.
- `catalog_publications` links the stable item UUID to content and location. Its sequence orders observations even within one second. The job supplies the destination device and share, initiator and source. The item retains its binding and path. The publication retains the observed file modification time and verification acceptance time. Volume and share removal must not cascade to this evidence.

Migration preserves old rows, including absent digests. A v3 digest can represent a directory cursor or a prefix. Even a completed file with a valid full digest can lack a reliable historical volume association after grant removal. No automatic backfill, filesystem walk or startup catalog scan is performed. Any later import must establish provenance explicitly.

Knowledge is scoped to this profile and may be stale. A digest proves neither ownership nor present access, existence or availability. No catalog wire operation, remote hash lookup, automatic replication, duplicate deletion or transfer skipping is provided.

## Publication in 3H.2

The destination records only regular files published by durable jobs. The same path handles owner-local copies, downloads, uploads and controller-initiated direct transfers. No controller connection or additional source request is needed. Legacy foreground one-shot commands have no transfer item and remain outside this catalog.

1. For a scalar file, use the verified whole-file readback against the final cumulative digest. For a group, each member's only range covers its entire file. Compare that member's synced readback with its own expected BLAKE3 digest. Empty files use the verified empty-file digest. Take size and modification time from existing file metadata. A directory cursor, an unverified stage and a partial checkpoint never qualify.
2. Preserve the durable publication intent, source checks, live authorization, parent and stage bindings, exclusive rename and both directory syncs. Under the existing finish writer, require a matching item UUID, job, path, binding, offset, size, digest and publishing state. Insert or reuse the content and volume-relative location, and link them to the item in the same transaction as completion. Every member of a group shares that transaction. No new commit, data read or filesystem sync is needed on the successful path.
3. The catalog records the UTC time the owner accepts verification at finish. Recovery can accept an older rename later. The timestamp does not describe continuous monitoring. A later job at the same path can point to another object without replacing earlier evidence. A duplicate submit returns the existing job. The unique item reference prevents duplicate facts.
4. If catalog persistence fails after rename, roll back the whole finish transaction and retain the existing publication intents. The job enters its bounded storage retry path. A missing stage requires the original target identity, size and whole digest. Recovery hashes outside the writer, rechecks the current grant, parent, name and metadata snapshot under the writer, then atomically records the item and publication. A mismatch cannot authorize replacement. A matching filename or digest alone is insufficient.

Skipped, cancelled-before-publication and conflicted files have no successful publication. Already committed siblings keep their evidence if the rest of a job fails. This schema supplies observations only. Attempt history, current availability, duplicate counts, verification commands and catalog query interfaces remain future work.
