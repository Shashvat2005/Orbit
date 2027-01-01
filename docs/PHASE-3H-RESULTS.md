# Phase 3H interim results · 3H.1 and 3H.2 only

**2027-01-01.** The [v4 schema and publication path](CATALOG.md) are implemented on the generated macOS sandbox. No catalog query, history command, duplicate analysis, explicit re-verification or statistics feature is available yet. Phase 3H remains open.

## Small release comparison

M2 Pro, 16 GiB, macOS, loopback, disposable test credentials. Three fresh jobs per workload per release binary, baseline `dccbad0` and the 3H.2 publication candidate. End-to-end medians include CLI polling. Engine timing excludes polling and idle queue delay. The candidate subsequently received a length-check ordering adjustment and a tighter metadata check on rename recovery. The final gate covered these changes.

| Download | Wall before → after | Engine before → after | C peak RSS MiB | C median CPU % of one core | Owner commit calls / filesystem syncs, both builds |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 × 1 KiB | 635 → 654 ms | 585 → 544 ms | 13.28 → 13.47 | 15.41 → 15.73 | 17 / 115 |
| 1,000 × 1 KiB | 5.054 → 5.170 s | 4.906 → 5.076 s | 14.33 → 14.14 | 17.33 → 18.08 | 115 / 1,099 |
| 1 × 8 MiB | 164 → 156 ms | 97 → 95 ms | 13.47 → 13.03 | 18.25 → 18.74 | 7 / 5 |

Wall time changed by +3.0%, +2.3% and −4.9% respectively, within overlapping sample ranges. The 1,000-file runs ranged from 4.963–5.130 s before and 4.967–5.309 s after. This is a smoke comparison. It cannot establish a general overhead bound. The 1,000-file median fell from 198 to 193 files/s. The new finish span, including the item update, took a median 18 ms total for those 1,000 files.

The 8 MiB sample retained 64 instrumented verification reads of 256 KiB across range and final readback. Group helpers still read each staged file once. The catalog consumes that verified digest with no additional content read, sync, peer request or independent per-file transaction. Counts use named owner spans, excluding SQLite-internal flushes. The group helper reads are established by code inspection, outside the worker thread's timing counters.

Across three 1,000-file jobs in one profile per build, the destination SQLite file and sidecars together grew by 5,840,440 bytes before and 7,384,968 bytes after. This measures active catalog and WAL growth from after routing through the last sample. It includes existing transfer records and WAL reuse. These fixtures repeat content. Do not extrapolate a per-object storage cost from the difference. Synthetic capacity and query measurements are deferred to 3H.6.

For each release, run the following from the checkout with the selected executable as `binary`. Build the baseline in a separate checkout or from an archive. Keep each build's profiles isolated.

```sh
source scripts/env.sh
cargo build --release --locked
binary=target/release/orbit
python3 -B scripts/perf_suite.py --binary "$binary" --mode download --count 100 --repeat 3
python3 -B scripts/perf_suite.py --binary "$binary" --mode download --count 1000 --repeat 3
python3 -B scripts/perf_suite.py --binary "$binary" --mode download --count 1 --size-kib 8192 --repeat 3
```

For footprint sampling use `bench_transfers.database_bytes(lab)["c"]` just after the last route and after the last sample while the node is running. The comparison used a temporary wrapper for these two readings. No raw traces, credentials or runtime databases are committed.

## Targeted gates

Formatting, strict Clippy, release builds, 60 default and 5 opt-in Rust tests passed. The extended three-node, recovery and grouped labs passed, including a generated v3 provider upgraded in place. See the [test guide](TESTING.md). The migration tests preserve v1–v3 data and exercise rollback and retry. Catalog tests check binary identities, empty and duplicate siblings, separate volumes, same-path replacement, request replay, cancellation and conflict/skip outcomes. Failure injection rejects a scalar publication and the second member in a group. The transaction rolls back all item and catalog changes. Restoring the writer with the source offline reconciles the original destination inode and digest without repeating the transfer.

The process lab checks SQLite read-only before and after recovery from four group interruption points, with live authorization changes and partial success. These are child-process kills on generated data. They provide no physical power-loss or other-platform guarantee. The full 10,000-file run and broad validation matrix remain deferred.
