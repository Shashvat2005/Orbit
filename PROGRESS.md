# Orbit handoff · 2027-01-01

**Phase 3H.1 complete.** Schema v4 adds compact whole-file identities, volume-relative location keys and item-linked publication evidence. No backfill or path scan. Generated v1–v3 upgrade, rollback and retry, schema constraint and existing storage tests passed. Next wire `jobs/catalog.sql` into the existing scalar, grouped and recovered finish transactions. Stop after 3H.2 this session. No phase-3h tag.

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

This milestone was published to GitHub on `origin/master` with the original annotated baseline tags preserved.
