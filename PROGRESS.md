# Orbit handoff · 2027-01-01

**Pause after Phase 3H.2. Resume with 3H.3 only in a new session.** Baseline `phase-3p` remains `dccbad0`. The two new commits are local. Do not create `phase-3h` until the whole milestone passes validation. [Catalog design](docs/CATALOG.md) · [Interim results](docs/PHASE-3H-RESULTS.md)

- **3H.1 · `b8d1c6c`** adds three STRICT v4 tables in `crates/orbit-core/src/jobs/catalog.sql`. V1–v3 upgrades preserve earlier records and leave these tables empty. No historical backfill or path scans. Older binaries cannot open a v4 profile.
- **3H.2** reuses the full BLAKE3 readback through `jobs/catalog.rs`. Scalar, grouped and recovered publications commit item success and catalog evidence together. Paths are volume-relative bytes. Existing item and job IDs retain attribution. Foreground one-shot commands, CLI and network catalog queries are outside this scope.
- **Gate** · format, strict Clippy, release, 60 default and 5 opt-in Rust tests. The extended three-node, recovery and grouped publication labs passed. Three 1,000 × 1 KiB downloads per build showed median 5.054 → 5.170 s with unchanged commit and sync counts. No 10,000-file run this session.

## Remaining Phase 3H

1. **3H.3 · Persistent history.** Start from `jobs/mod.rs` acceptance and controls, `jobs/scheduler.rs` claim and settle, recovery intents and `catalog_publications.item_id`. Distinguish job, attempt, immutable event and successful file. Preserve legacy outcomes with unknown digests. Record stable source, controller and owner attribution, path snapshots, UTC times, available byte counts and failure/verification outcomes. Handle retries and lost acknowledgements exactly once. Add bounded indexed filters, pagination, item expansion and local human/JSON history views. Keep controller access limited to current authorized scope after reconnect. Avoid new commits per file.
2. **3H.4 · Location and lookup.** Build authorized last-observation views and exact-content lookup by content, item or selected sandbox file. Handle reattachment, replacement, aliases, ambiguous volume IDs and duplicates without claiming present availability, protection or reclaimable space. No automatic skipping or deletion.
3. **3H.5 · Explicit verification and statistics.** Add bounded cancellable verification, progress, independent expected versus observed facts and stale, missing, changed, inaccessible and offline states. Expose privacy-scoped catalog commands and logical protection counts. No background scans or global remote hash queries.
4. **3H.6 · Validation.** Cover remaining authorization, disconnect, rename, recovery, concurrency and pagination cases. Measure database, WAL, indexes, query plans and latency on generated 1k, 10k and 100k records. Compare the full release transfer matrix to `phase-3p` including 10,000 small files and larger files. Finish the docs and CLI walkthrough, run all gates and only then tag `phase-3h`.

**Phase 3P complete for generated macOS sandbox storage and loopback.** [Results, methodology and replay bounds](docs/PHASE-3P-RESULTS.md) · [Operations](docs/TRANSFERS.md) · [Security](docs/SECURITY.md) · [Testing](docs/TESTING.md)

The same tiny-file workload took 5.997 s for 1,000 files against a fresh 45.537 s baseline. The 10,000-file run took 57.878 s against 487.83 s historically. File and directory sync plus publisher commits dominated the original small-file cost. Up to 32 fresh siblings share persistence boundaries, retaining individual verified stages and exclusive renames. The default remains 4 MiB. The larger 64 MiB interval reached 259 MiB/s local and 224 MiB/s remote on 128 MiB files, with up to 64 MiB replay in the controlled kill. Default download performance was essentially unchanged in an alternating comparison.

**Phase 3C follows 3H.** Start with Linux builds and generated filesystem, restart and descriptor-limit tests. Then validate native Windows containment, file identity, handle lifetime, flush and exclusive rename. Treat NTFS, exFAT, network filesystems and power-loss behavior separately. Physical drives and personal data remain out of scope. Phase 3D retains the original [Impeccable brief](docs/DESIGN-BRIEF.md). The production frontend and daemon remain Phase 4. See the [roadmap](docs/ROADMAP.md).

## What to run

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --workspace --locked -- --ignored
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
python3 -B scripts/batch_recovery.py
python3 -B scripts/checkpoint_recovery.py
python3 -B scripts/perf_suite.py --mode download --count 100 --repeat 3
```

- Formatting, strict Clippy, release, 52 default and 5 opt-in Rust tests, all four process labs and release comparisons passed. The grouped lab also passed against a `phase-3` provider. Each of 12 checkpoint restarts resumed at the recorded offset. No orphaned transfer nodes remained.
- The destination owns execution under one profile lease. Schema v4 preserves v3 jobs and prior grants. Review existing peer write grants before starting upgraded nodes. Starting the listener enables WAL. Only generated slots are supported. See [ADR 005](docs/decisions/005-transfers.md).
- The host was an M2 Pro MacBook Pro, 16 GiB, macOS 27.0.1, Rust 1.101.0. Physical media, power cuts, real LAN, live Keychain and other platforms remain unverified. Failed and cancelled stages may retain disk space. There is no automatic source deletion or stage collection.

## Git milestones

| Phase | Commit | Delivered |
| --- | --- | --- |
| 0–1 | `b26e378` · phase-1 | Storage, markers, catalog, verified one-shot copy |
| 2 | `7309007` · phase-2 | Durable identities, bilateral trust, Rustls, browsing and one-shot remote reads |
| 3.1 | `1f18c05` | V3 jobs, scoped controls and recovery intents |
| 3.2 | `486b4a5` | Worker pool, space reservations, checkpoints and publication |
| 3.3 | `16f0ef8` | Authorized remote control, uploads, downloads and ranges |
| 3.4 | `b03a967` | Independent controller and endpoint failure proof |
| 3.5 | `7de9ce5` | Incremental trees, conflicts and partial retry |
| 3.6a | `6f0f813` | WAL, preparation transactions, recovery and measurement labs |
| 3.6b | `8f7cff5` | Provenance checks, retry quotas, rename and large-offset tests |
| 3 | `d543f72` · phase-3 | [Destination-owned transfer baseline](docs/PHASE-3-RESULTS.md) |
| 3P.1 | `dc8ff7d` | Exclusive worker and provider profiles, reproducible benchmark suite |
| 3P.2 | `9a966c2` | Negotiated small-file groups, bounded verification and publication recovery |
| 3P.3 | `f3f3ac0` | Reusable streaming buffers, coalesced stage writes and timestamp sync |
| 3P.4 | `dfae4b3` | Segmented checkpoint options and sender-offset recovery tests |
| 3P.5 | `155c337` | Live revocation, grouped fault injection, mixed-version and resource validation |
| 3P | `phase-3p` | Measurements, regression record and Phase 3C handoff |

Phase 3P was published to GitHub on `origin/master` with the original annotated baseline tags preserved.
