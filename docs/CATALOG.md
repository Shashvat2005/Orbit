# Destination content catalog

The catalog belongs to the destination profile. Opening the database applies pending migrations through v8 in a single immediate transaction. V4 introduced three tables for new publications. The version advances only when that transaction commits. Preserve a consistent backup including SQLite sidecars before upgrade. Earlier binaries reject newer versions. V5 adds history, v6 introduces the location views, v7 adds explicit check observations and v8 changes the read plan without rewriting transfer rows.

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

Skipped, cancelled-before-publication and conflicted files have no successful publication. Already committed siblings keep their evidence if the rest of a job fails.

## History and attribution

`history list` returns job aggregates, `history search` returns items and `history inspect JOB` pages through immutable events in sequence order alongside the current job summary. These local owner commands can describe historical shares that have since been removed. A controller can use `remote PEER ADDRESS transfers events JOB` to read 16 job-level transitions per page. Only an authorized initiating peer can do that. The source may have its own traffic evidence. A controller does not receive or own a replicated catalog.

The stable job UUID joins the immutable request, owner device UUID, initiating principal, source and destination share identifiers and accepted direction. Remote identities use authenticated fingerprints. Local principals use the recorded owner UUID. A local source can have a volume snapshot. The remote protocol does not attest the remote source volume, so its value is null. Device labels and mount names are outside these identifiers. A job initiated by a third device links that controller, the source and the destination even if the controller goes offline. A content match across jobs establishes equality only. There is no inferred lineage between matching publications.

Job status, item state and cumulative I/O counters can change. V5 triggers record acceptance, attempts, interruptions, controls, settlement, item outcomes and retries in the original transactions. A local sequence identifies each event. A partial unique index admits just one completed event per item. Failed attempts retain their destination and reason even after a retry. Publication links identify verified regular files. Directories have aggregate job counts, never content digests. Successful job completion can include skips. An unprocessed child of a cancelled job can still have a queued item state. Inspect the job outcome with it. Byte counts are available at job scope, while item size and checkpointed offset are logical progress. Failed discovery may leave the size unknown. Timestamps are UTC Unix seconds. The job summary also reports elapsed seconds from first observed start to terminal update when both are available. This interval includes pauses and retries. Event ordering uses sequence when clocks tie.

An upgrade records a single legacy observation of each existing job. Individual old attempts remain unknown. A v4 publication can attest the destination volume when all publications of that job agree, even after a grant is removed. Other historical volume snapshots remain unknown. Pre-v4 items stay searchable without invented digest evidence.

`list` and `search` accept `--date YYYY-MM-DD`, `--from` and `--until` (inclusive UTC days, or an inclusive start and exclusive end in Unix seconds), `--device`, `--share`, `--source-share`, `--destination-share`, `--volume`, `--direction local|download|upload|direct`, `--job`, `--status`, `--filename`, `--extension`, `--min-size`, `--max-size` and `--digest`. Date filters use job creation. Status matches current or recorded outcomes at the selected level, so a current success can match an earlier failure. A job matches item filters when one item satisfies all of them. Filename matches the exact original or destination basename. Extension comparison ignores ASCII case. Sizes are bytes.

Use `--order asc|desc` and `--limit 1..100` with `--offset`. Job order is creation time and insertion order, item order is insertion order, publication order uses sequence and duplicate order uses local content ID. Read `next_offset` until null. Each request sees one page. New writes between requests can shift offsets. Stable IDs support client-side reconciliation. Deep offsets remain linear. Name filters can examine many rows, especially without a job constraint.

## Locations and estimates

- `catalog inspect LOCATION` examines one location. `catalog locate DIGEST` returns the latest matching destination observations. `catalog lookup --digest DIGEST`, `--item ITEM` or `--file SHARE RELATIVE_PATH` include previous successful publications, marking replaced paths `superseded`. A digest can be 64 hexadecimal digits or prefixed with `blake3-256:`. Item and file lookups also match logical size. The selected file is read explicitly and never registered by lookup. Lookup also reports eligible copies, whether any exact group has duplicates and estimated redundant bytes across all matching heads, independently of the result page.
- These APIs and `catalog stats` accept `--share SHARE` to narrow current destination grants. A scoped file lookup requires the same input grant. Without that filter the trusted local owner can compare across currently granted local shares. The original grant ID and volume must both match. The newest publication wins even if its grant later disappears. Removing that grant cannot expose an earlier superseded observation as current.
- The recorded owner, volume UUID, current attachment state, current slot, first observed publication on that share at that path, publication time, last check, latest decisive evidence and last verified time have separate fields. An owner marked `historical` is an older local identity. No peer liveness is inferred. Attachment resolution consults immediate sandbox slots. A different volume at an old path cannot stand in for the original. Duplicate markers block file access. Files remain `unknown` unless `--live` requests an authorized metadata probe on that page. A match compares binding, length and whole-second mtime. Only a full verification can detect same-size edits that preserve those fields.
- `catalog duplicates [--min-size BYTES]` groups exact identities at the latest eligible paths. `known_locations` counts distinct volume and device/inode bindings. Stage UUIDs are stripped. The registry has one share per volume, and regular-file opens reject hard links. Historical inode reuse can conservatively undercount. `verified_locations` counts publication or explicit verification with no later inconclusive or adverse result. `recently_verified_24h` adds a rolling 24-hour cutoff. Accessibility remains unknown without explicit probes. Use `locate DIGEST --live` to page through the specific devices, volumes, per-file times and metadata results.
- `catalog stats` aggregates authorized heads. Known objects and locations include stale observations. Eligible totals exclude decisive changed, missing and unstable files. Each eligible object contributes its size once to unique bytes and once per distinct binding to logical bytes. The difference estimates redundancy. Single, multiple and multi-volume counts refer to eligible identities. Offline counts use the current attachment snapshot and can overlap other counts. Inaccessible reflects the last denied or unreadable check. Ambiguous or otherwise uncertain attachments are separate. Pending counts heads whose latest explicit result is absent or unsuccessful. There is no expiry policy. A successful check is only evidence at its timestamp.
- Historical copies on disconnected volumes can contribute to these estimates. Files deleted or changed since the last check may still be counted. No estimate establishes present existence, reclaimable physical space, independent failure domains or backup safety. Sparse files, clones and shared blocks further limit physical interpretation.

## Explicit integrity checks

`catalog verify LOCATION [LOCATION ...]` accepts up to 1,000 selected IDs. `--digest DIGEST` verifies authorized latest observations of that digest. `--share SHARE` visits recorded heads only. Each invocation fixes an upper publication sequence, pages by sequence in groups of 128, opens one regular file at a time and hashes with a 256 KiB buffer. Progress goes to stderr. JSON stdout contains totals and up to 100 details. Ctrl-C cancels between chunks or records. Completed batches survive interruption. Current uncommitted work can be repeated.

Checks bind the original publication, current grant and volume, open from the share root and compare file identity and metadata before and after reading. A changed binding or size is already grounds to report `changed`. Matching size alone never verifies content. Replacement during reading produces `modified_during_verification`. A short writer rechecks the publication and grant and rejects delayed results if another verifier recorded a check during the batch. `superseded_or_denied` means the result could no longer be recorded against the current authorized head. Filesystem errors are classified as missing, offline, ambiguous, denied or unreadable. An inconclusive attempt cannot restore a location already known to be changed or missing. Expected digests stay immutable. A change may be intentional and does not diagnose corruption. A new successful publication can establish a new identity.

## Reproduce with disposable storage

Build `target/release/orbit` first. From the checkout root this example uses the same temporary HOME, disposable credentials and loopback-only node as the tests. It prints the public CLI results and cleans up on exit. Remove `--json` from individual equivalent shell commands for terminal rendering. Run `python3 -B scripts/catalog_lab.py` for the automated multi-page version.

```sh
PYTHONPATH=scripts python3 -B - <<'PY'
from pathlib import Path
from three_nodes import Lab

with Lab(Path("target/release/orbit")) as lab:
    lab.init("c")
    share = lab.share("c", "demo")
    (lab.files("c", "demo") / "input.bin").write_bytes(b"fixture")
    lab.start("c")
    def orbit(*args):
        return lab.run("c", *args)
    for name in ("one.bin", "two.bin"):
        job = orbit("transfers", "submit", share, "input.bin", share, name)["id"]
        lab.wait("c", job, "completed")
    print(orbit("history", "list", "--status", "completed"))
    print(orbit("history", "inspect", job))
    print(orbit("history", "search", "--extension", "bin"))
    found = orbit("catalog", "lookup", "--file", share, "input.bin")
    print(orbit("catalog", "locate", found["digest"], "--live"))
    print(orbit("catalog", "duplicates", "--min-size", 1))
    location = found["locations"][0]["location_id"]
    print(orbit("catalog", "verify", location))
    print(orbit("catalog", "inspect", location))
    print(orbit("catalog", "stats", "--share", share))
PY
```

The Rust `Engine` exposes these queries and progress callbacks independently of CLI rendering. Future local IPC must enforce the same owner and grant boundaries. No frontend or IPC listener ships in this phase.
