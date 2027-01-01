# Orbit handoff · 2027-01-01

**Phase 3P.5 validated.** `./scripts/check.sh`, the ignored Rust tests (52 default plus 5 opt-in overall), the extended three-node and recovery labs, the grouped lab with a phase-3 provider, and 12 checkpoint kills passed. Four publication interruptions and mid-stream controller revocation were exercised. `python3 -B scripts/bench_transfers.py --tiny-count 100 1000 10000` verified all contents in 0.867, 5.997 and 57.878 s respectively. Reversed-order 64 MiB download comparisons were essentially flat at the default. Next publish results and tag the phase after document checks.

**Phase 3P.4** keeps the default at 4 MiB. Explicit intervals up to 64 MiB use at most four independently verified 16 MiB ranges. `python3 -B scripts/checkpoint_recovery.py` killed C before and after the second commit at six widths. All 12 restarts requested exactly the durable offset, replaying one or zero intervals. The 128 MiB sweep reached 224 MiB/s remote and 259 MiB/s local at the largest override, with 64 MiB at risk of replay. Formatting, strict Clippy, Rust tests and release passed. Next run full regressions and release comparisons.

**Phase 3P.3** keeps 64 KiB authenticated frames and reuses 256 KiB I/O buffers. Three 64 MiB samples per size put local and download engine medians at 360 and 460 ms, down from 378 and 483 ms with 64 KiB. The last stage sync covers data and timestamps together. All verification passes remain. Rust tests, strict Clippy, release and the five-size sweep passed. Next measure the durable interval and restart costs.

**Phase 3P.2** groups up to 32 fresh siblings and 1 MiB behind three persistence boundaries. Each file retains a synced, verified stage and exclusive publication. The verification budget is eight across executor lanes. Strict Clippy, Rust tests, release, `python3 -B scripts/batch_recovery.py` and a mixed-version transfer from a phase-3 provider passed. Initial 100-file download engine time fell to 0.625 s with four workers. Next measure streaming buffers and checkpoint replay.

**Phase 3P in progress.** Phase 3P.1 reproduced 45.54 s for 1,000 historical small files at d543f72. For 100 x 1 KiB downloads, 4.97 s engine wall included 1.27 s directory sync, 0.83 s file sync and 1.73 s in four publisher commit paths per file. Two TLS sessions served 305 requests. Source traffic persistence overlapped receiver wait. Next group small-file persistence with crash reconciliation. Run `python3 -B scripts/perf_suite.py --mode download --count 100 --repeat 3` after building release. The user authorized GitHub pushes for this milestone.

**Phase 3 complete for the macOS sandbox and loopback. Phase 3C follows performance engineering.** Start with a Linux build and generated fixture suite. Follow with native Windows handle, reparse, metadata and publication checks. No production data or hardware test is authorized by this milestone. Phase 3D is the preserved [Impeccable brief](docs/DESIGN-BRIEF.md). Phase 4 is the production desktop frontend and local IPC. See the [roadmap](docs/ROADMAP.md).

## What to run

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --workspace --locked -- --ignored
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
```

- The destination owns and executes every durable copy under one profile lease. V3 preserves existing identities and grants. Starting a server enables WAL. **Review prior write grants** before starting upgraded nodes. Only private generated slots are supported. [Commands and recovery](docs/TRANSFERS.md) · [decision](docs/decisions/005-transfers.md) · [security](docs/SECURITY.md)
- 49 default and 5 opt-in Rust tests passed. Format, strict Clippy and release builds passed. Two final consecutive network and process lab runs passed. A watched an 8 MiB B-to-C transfer, then its CLI and node were killed. The providers finished independently. A sent and received zero payload bytes and recovered status on reconnect.
- [Results](docs/PHASE-3-RESULTS.md) include 1 GiB verified local and remote copies, 10,000 files, five checkpoint sizes, two concurrency levels and fresh versus persistent TLS costs. The 4 MiB default bounds usual replay. Sync overhead, prefix rehash and rescanning wide directories are significant. Small files reached about 20–22/s. The legacy one-shot download retains its separate 64 MiB cap.
- Tests used a MacBook Pro M2 Pro, 16 GiB, macOS 27.0.1, workspace Rust 1.101.0. No personal data, real keys or physical storage writes. Reboot, power loss, live Keychain, multicast, actual LAN, Linux, Windows, mobile, native removable media and archive scale remain unverified. Stages can consume space after failure or cancellation. There is no automatic source deletion or job-stage garbage collection.

## Local milestones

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

The phase-3 checkpoint includes the walkthrough, verification record and CLI help. The user authorized publishing these checkpoints to GitHub.
