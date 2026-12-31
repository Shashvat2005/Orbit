# Validation

Run from the checkout root with stable Rust, Clippy, rustfmt and a native compiler. Test dependencies may also use CMake.

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --locked -p orbit-core --test loopback -- --ignored
cargo build --locked --release --example storage_bench
/usr/bin/time -l target/release/examples/storage_bench
```

The check script runs format verification, strict workspace Clippy over all targets, workspace tests and a release build. The separate opt-in TLS tests bind 127.0.0.1 on an ephemeral port and use independent temporary catalogs in one process. They neither install trust roots nor persist credentials. All filesystem fixtures are generated inside temporary homes. Only the macOS mount table is read outside these fixtures for native enumeration.

## Verified on Apple M2 Pro, 16 GiB, macOS 27.0.1, Rust 1.101.0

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

No physical test is needed for this checkpoint. Future validation needs explicit authorization for a disposable removable volume, hot-unplug and power-loss testing, exFAT conflict and durability tests, Windows reparse points, Linux/ARM builds, LAN failure conditions and real phone permission and suspension behavior.
