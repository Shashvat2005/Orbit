# Validation

Run from the checkout root with stable Rust, Clippy, rustfmt and a native compiler. Test dependencies may also use CMake.

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --workspace --locked -- --ignored
python3 scripts/bench_nodes.py
cargo build --locked --release --example storage_bench
/usr/bin/time -l target/release/examples/storage_bench
```

The check script runs format verification, strict workspace Clippy over all targets, workspace tests and a release build. The separate opt-in TLS tests bind 127.0.0.1 on an ephemeral port and use independent temporary catalogs in one process. They neither install trust roots nor persist credentials. All filesystem fixtures are generated inside temporary homes. Only the macOS mount table is read outside these fixtures for native enumeration.

## Phase 3H

Run `source scripts/env.sh`, then `cargo test --locked -p orbit-core --test catalog_migration` and `cargo test --locked -p orbit-core --lib jobs::`. The generated fixtures cover rollback, legacy data, full digest constraints, same-path replacement, replay, cancellation and a catalog failure after rename. Run `./scripts/check.sh` before using the release labs.

`python3 -B scripts/batch_recovery.py` now checks the owner’s generated SQLite catalog read-only at each kill and after restart. Use Python with SQLite 3.37 or newer for STRICT tables. For mixed versions, pass `--phase3-binary PATH` to initialize B with its own v3 binary before upgrading it. Never open an upgraded profile with an old binary. See [release and scale results](PHASE-3H-RESULTS.md).

Run the following from the checkout root. Use generated data and disposable HOME profiles only. The catalog lab checks concurrent history and statistics during a 300-file grouped publication, cancellation, pagination, device rename, denied lookups, duplicates and all three explicit verification selectors. The extended controller lab checks timeline access after disconnect, grant downgrade and lost completion. Group recovery compares successful file events with durable publications.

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

### Reproduce the catalog measurements

Use an idle Mac with several GiB free. Run each workload sequentially. A private directory under `.local` holds the archived source, release binary and traces. Keep those private and remove only that generated directory after review. Reports exclude credentials. The baseline creates its own disposable profiles and never opens candidate databases.

```sh
source scripts/env.sh
mkdir -p .local
work=$(mktemp -d "$PWD/.local/catalog.XXXXXXXX")
mkdir "$work/base"
git archive phase-3p | tar -x -C "$work/base"
cargo build --release --locked --manifest-path "$work/base/Cargo.toml"
cargo build --release --locked
python3 -B scripts/batch_recovery.py --phase3-binary "$work/base/target/release/orbit"
python3 -B scripts/catalog_transfers.py --binary "$work/base/target/release/orbit" --output "$work/before"
python3 -B scripts/catalog_transfers.py --binary target/release/orbit --output "$work/after"
cargo build --release --locked --example catalog_bench
for n in 1000 10000 100000 1000000
do
  /usr/bin/time -l target/release/examples/catalog_bench "$n" >"$work/$n.json" 2>"$work/$n.time"
done
```

The matrix accepts repeated `--case` and `--repeat N`. Use a new output directory per invocation. To check the two variable workloads, run `--case local64 --case download256 --repeat 1` for each binary in alternating order across four pairs. The synthetic benchmark accepts only the four listed sizes. It uses a fresh temporary profile per process, an actual migrated schema, bounded metadata insertion, SQLite `dbstat` and representative query plans. Its synthetic paths and checksums describe no user files. First-page, deep-page and aggregate queries run against the public Rust API. `/usr/bin/time -l` supplies process high-water RSS in bytes on macOS.

## Phase 3P

Run the check script and opt-in Rust tests above. Use the following release labs in order. Every node uses a generated temporary HOME and test credentials. The grouped publication and checkpoint labs deliberately kill their own children. For mixed-version validation, optionally add `--phase3-binary PATH` to the batch lab using a trusted release binary built at `phase-3`.

```sh
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
python3 -B scripts/batch_recovery.py
python3 -B scripts/checkpoint_recovery.py
python3 -B scripts/perf_suite.py --mode download --count 100 --repeat 3
```

The last command emits JSON Lines. `sample.wall_seconds` includes submission and polling. For a successfully profiled job, `sample.profile[0].elapsed_us` covers the engine from claim through settlement. Per-thread spans exclude nested time. Provider reports from the final `profile` record overlap receiver waits. Report network peers independently. Use `--fds` for sampled descriptor counts with `lsof` and `--idle` for a three-second idle observation. `--binary PATH` selects a release build. The script caps combined live file payload at 3 GiB and checks free space. The staging file becomes the result by rename. The historical benchmark checks for 10 GiB free separately.

[Phase 3P measurements](PHASE-3P-RESULTS.md) include the worker, buffer and interval sweeps, replay bounds, before-and-after builds and exact workload commands. Keep raw traces and test credentials out of Git. Run the long workloads separately from CPU- or disk-intensive tests.

## Phase 3 · macOS sandbox and loopback

Run the gate above, then these release labs. The automation uses system Python 3, a private temporary HOME, generated slots and the disposable credential adapter. The latency instrumentation requires the test store. The normal Rust test suite never starts a listener.

```sh
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
cargo build --locked --release -p orbit-core --example latency
python3 -B scripts/latency.py
python3 -B scripts/bench_transfers.py --quick
python3 -B scripts/bench_transfers.py
# Separate longer small-file workload
python3 -B scripts/bench_transfers.py --many-only
```

The transfer benchmark checks for 10 GiB of free space. The standard run uses files up to 1 GiB and checks each generated target before removing the sample. The longer directory run can take several minutes. See [performance, failure coverage and limitations](PHASE-3-RESULTS.md) and the [three-node walkthrough](TRANSFERS.md).

The final gate passed 49 default tests and 5 opt-in tests. The 14 new Rust tests cover v2 upgrade, replay, authorization and recovery boundaries. The five prior opt-in tests and both new process labs passed twice in succession on the final release candidate. The separate harness assertions are excluded from the Rust total.

## Phase 2 · Apple M2 Pro, 16 GiB, macOS 27.0.1, Rust 1.101.0

35 default tests and 5 opt-in tests passed. The five network tests ran three consecutive times with no residual Orbit processes detected. The original two TLS probes are joined by three integration tests using independent CLI processes, named disposable profiles and ephemeral loopback ports. The release [walkthrough](TWO-NODES.md) also passed.

The tests cover populated v1 migration, credential loss and replacement, orphaned trust, interrupted pairing, expiry, rejection, replay, trust after restart, altered endpoints, an interrupted provider, three-party permissions, withdrawal on an open session, re-pairing with no grants, pagination, Unicode, traversal, missing storage, verified 1 MiB transfer, cancellation and destination conflicts. Discovery tests exercise pure filters and invalid inputs only.

### Release loopback observations

The Python 3 benchmark runs the release CLI in two temporary profiles. Client timings include process startup, catalog access, a fresh TCP and TLS connection, the request, response decoding and exit. They do not isolate handshake time. The script generates 11,000 empty entries plus 1, 16 and 64 MiB source files and disposable copies after checking for 2 GiB free. It never needs multicast.

| Operation | Runs | Median | p95 |
| --- | ---: | ---: | ---: |
| Listener start to ready | 12 | 20.832 ms | — |
| First ping after restart | 5 | 66.963 ms | — |
| Authenticated ping | 25 | 37.681 ms | 38.333 ms |
| List grants | 25 | 37.426 ms | 37.801 ms |
| Stat | 25 | 37.700 ms | 37.958 ms |
| First 100 of 1,000 | 25 | 37.500 ms | 38.565 ms |
| First 100 of 10,000 | 25 | 37.587 ms | 39.619 ms |
| Four simultaneous ping processes, batch | 10 | 36.844 ms | — |
| Verified download, 1 / 16 / 64 MiB | 3 each | 17.57 / 183.68 / 329.04 MiB/s | — |

Idle server RSS was 9,440 KiB and CPU about 0.33% of one core over three seconds. A separate 64 MiB download sampled with ps ten times peaked at 11,728 KiB server and 11,120 KiB client RSS. Short samples can miss peaks. No network shaping, Wi-Fi, physical LAN or internet performance was measured.

The storage harness rerun gave 0.275 ms open, 0.670 / 0.484 ms first pages and 1.839 / 19.337 ms full walks for 1k / 10k. Metadata took 0.130 ms. CLI status median was 5.048 ms over 21 runs. BLAKE3 read was 1,631.6 MiB/s and verified local copy 409.9 MiB/s. The 1k first page was slower and maximum RSS rose from 4,866,048 to 8,814,592 bytes. The 10k walk and copy were within 3% of the earlier run. Repeat under controlled conditions before attributing a regression or setting budgets.

## Phase 1 baseline

2027-01-01, 24 default tests and 2 explicit loopback tests passed. Three CLI process tests cover restart, JSON/errors, grants, copying and native listing. Two mount tests, 13 storage tests, five copy tests and one frame-size test cover bounded enumeration, permissions, Unicode, disappearing entries, registration races, rollback, identity, escape attempts, cancellation, corruption and publication. The release smoke test used a temporary HOME.

| Release benchmark | Median |
| --- | ---: |
| Warm catalog open, identity and close, 31 runs | 0.303 ms |
| CLI status including process and JSON, 21 runs | 5.582 ms |
| First 100 of 1,000 / 10,000 entries, 11 runs | 0.523 / 0.474 ms |
| Full 1,000 / 10,000 entries in 256-entry pages, 5 runs | 1.868 / 19.218 ms |
| Authorized metadata lookup, 101 runs | 0.133 ms |
| BLAKE3 read of 16 MiB, 5 runs | 1,640.1 MiB/s |
| Verified 16 MiB copy including sync, 3 runs | 421.8 MiB/s |

The benchmark process peaked at 4,866,048 bytes maximum resident set size according to macOS time. The separate CLI measurement timed repeated release `--json status` subprocess calls from Python using one registered volume and share. These warm local figures include filesystem caching. The copy figure describes logical source bytes per second. Do not extrapolate to real SSDs, networks or long transfers.

Default fixtures use 11,000 empty entries and 64 MiB of file content. The harness checks available capacity first. Only explicitly passing `--large` adds 100,000 entries and requires 4 GiB free. That mode was not run.

## Manual gates

No manual action is needed for the loopback lab. Before relying on physical networking, authorize a disposable macOS Keychain profile, verify persistence across reboot, deny access and test explicit recovery. On two authorized private LAN hosts compare fingerprints independently, verify manual reconnection, then opt into discovery and test interface loss and permission denial. Never share personal drives in this build. Future validation also needs a disposable exFAT volume with permission, Windows reparse points, Linux/ARM builds and real phone permission and suspension tests.
