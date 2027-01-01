# Orbit handoff · 2027-01-01

**Phase 3H complete for generated macOS sandbox storage and loopback.** [Catalog behavior and reproduction](docs/CATALOG.md) · [Performance and recovery evidence](docs/PHASE-3H-RESULTS.md) · [Security](docs/SECURITY.md) · [Test guide](docs/TESTING.md)

The destination records verified whole-file content, location and transfer evidence in the existing finish transaction. No extra file read, synchronization or per-file transaction is required on successful publication. Job transitions and terminal item events survive restarts and retries. The profile owner can query private historical evidence, including old grants. All catalog location, duplicate, lookup, integrity and statistics commands use current destination grants. A controller can reconnect to retrieve only its own still-authorized job events. No remote catalog or digest search is exposed.

- **Schema v8** migrates v1–v7 transactionally. Old prefix hashes are never promoted. Existing v4 evidence can preserve a known original destination volume even after share removal. Back up the database consistently with sidecars before upgrading. Old binaries reject newer profiles.
- **Measured on M2 Pro** (16 GiB, macOS 27.0.1, Rust 1.101.0). A 10,000 × 1 KiB download took 49.094 → 50.574 seconds against `phase-3p` with unchanged commit and sync counts. The 256 MiB single-run difference fell to 0.3% across four alternating pairs. At one million generated items the SQLite file was 1,399,406,592 bytes. Digest lookup took 0.46 ms, the first 50 duplicate groups 0.64 ms, full statistics 3.55 seconds. Statistics and deep offsets remain scale-sensitive.
- **Validation** covered 70 default and 5 opt-in Rust tests, strict Clippy, formatting, release, the generated catalog CLI lab, extended three-node lab, restart, grouped fault and checkpoint suites. All 32 requested scenario categories are mapped in the results. No generated databases, credentials or raw traces are tracked.
- **Limits** apply to durable destination jobs. One-shot operations remain outside history. Matching digests and known offline locations do not establish backup protection. Rechecks are explicit. No automatic scanning, deduplication, cleanup or transfer skipping. Failed and cancelled staging files can retain space. Real drives, power loss, LAN, live Keychain and other platforms are unverified.

## Resume at Phase 3C

1. Begin from the local annotated `phase-3h` commit. Check `git status -sb` and `git show phase-3h`. Run the commands below on the baseline before porting. The seven Phase 3H commits and tag are local. Preserve the published `phase-3p` and earlier tags.
2. Start with a native Linux build and generated filesystem tests. Exercise migration, descriptor limits, link rejection, stable bindings, exclusive publication, restart and checkpoint recovery. Record differences in timestamp precision, directory flush and identity handling.
3. Validate native Windows containment, reparse points, Unicode and case behavior, handle lifetime, file IDs, locks, flush, no-replace and credentials. Require per-filesystem evidence before claiming NTFS, exFAT, network storage or power-loss behavior. Use generated fixtures only. Physical media require separate approval.
4. Stop at the compatibility gate. Phase 3D keeps the [Impeccable brief](docs/DESIGN-BRIEF.md) unchanged. Daemon, local IPC and Flutter work remain in Phase 4. [Roadmap](docs/ROADMAP.md)

## What to run

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --workspace --locked -- --ignored
python3 -B scripts/catalog_lab.py
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
python3 -B scripts/batch_recovery.py
python3 -B scripts/checkpoint_recovery.py
```

For the mixed-version lab, the pinned Phase 3P build and full matrices, follow [the measurement procedure](docs/TESTING.md#reproduce-the-catalog-measurements). Never open an upgraded profile with an older binary.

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
| 3H.1 | `b8d1c6c` | Transactional v4 catalog and legacy preservation |
| 3H.2 | `c2a2ade` | Whole-file digest reuse and atomic publication |
| 3H.3 | `319dfee` | Persistent transfer history and authorized controller events |
| 3H.4 | `e9c1675` | Location tracking and duplicate queries |
| 3H.5 | `d631312` | Explicit integrity verification and statistics |
| 3H.6 | `b81d1fd` | Scale and recovery gates, v8 query plans and CLI validation |
| 3H | `phase-3h` | Final documentation, measurements and handoff |

The published baseline is `phase-3p` at `dccbad0`. This phase leaves the remote unchanged.
