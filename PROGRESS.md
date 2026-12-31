# Orbit handoff · 2027-01-01

Phase 0 and the Phase 1 sandbox foundation are complete on Apple Silicon macOS. Next is **Phase 2, device identity, pairing and authenticated LAN control**. No frontend until the Phase 3.5 design decision. See [roadmap](docs/ROADMAP.md) and [design brief](docs/DESIGN-BRIEF.md).

- Started with an empty Git checkout. macOS 27.0.1, M2 Pro 16 GiB, Xcode 27.3, Clang 21, CMake 4.0.3, system SQLite 3.54.0, Flutter 3.44.6, Dart 3.12.2. No Rust was on PATH. Checksum-verified rustup installed Rust/Cargo 1.101.0, Clippy and rustfmt under ignored `.local/`. No shell profile changes.
- Run `source scripts/env.sh` from the root, then `./scripts/check.sh`. Try `target/release/orbit --help`. [README](README.md) shows registration, grants and copying.
- `crates/orbit-core` owns native mount snapshots, UUIDs, SQLite 3.55.0 schema v1, sandbox markers, attachment validation, local permissions, paged browsing and verified single-file copies. `crates/orbit-cli` handles output, arguments and Ctrl-C. Desktop daemon/IPC is a future deployment boundary. See [architecture](docs/ARCHITECTURE.md).
- Format, strict Clippy and release build passed. 24 default tests plus 2 explicitly run loopback tests passed. Release smoke saw 25 mount records including system mounts, zero auto-registrations. Only generated temporary data used.
- Release medians for 1k / 10k entries, first 100 in 0.523 / 0.474 ms, full traversal in 1.868 / 19.218 ms. Metadata 0.133 ms, warm engine open 0.303 ms, CLI status 5.582 ms. Cached 16 MiB BLAKE3 read 1,640.1 MiB/s, verified copy 421.8 MiB/s, harness maximum RSS 4,866,048 bytes. [Method and commands](docs/TESTING.md).
- No real mount registration, physical unplug, exFAT write, platform port, production networking or persistent transfer queue. The TLS probe uses two test engines, ephemeral credentials and a fixed read grant. No service installed. See [security](docs/SECURITY.md) for trust assumptions and recovery.
- Next, specify the trust record, revocation and recovery rules. Test OS-protected credentials and deny-by-default per-device grants before exposing any LAN adapter. Evaluate restricted iroh settings against the [network ADR](docs/decisions/002-connectivity.md). No manual hardware test is required yet.

## Phase 2 in progress

2.1 · Baseline b26e378 tagged phase-1 after rerunning all 26 tests. Implemented named profiles, explicit Keychain and disposable credential adapters, identity consistency checks and schema v2. A populated v1 catalog retained its device, volume, share and readable file. Identity substitution, missing credential, permission, reset and all 13 storage tests passed. No personal Keychain access. Next implement pairing and per-device grant enforcement.

2.2 · Direct TLS 1.3, foreground listener, public invitation/reply cards, bilateral full-fingerprint approval and per-device grant commands. Two separate loopback processes paired and pinged in both directions. Trust lifecycle, framing and acknowledgement-retry tests passed. Remote file operations and discovery follow.

2.3 · Provider checks pairing epoch and grant revisions. Remote shares, browse, stat and 64 MiB bounded verified downloads work. Three opt-in CLI integration scenarios passed with separate processes, including active-session and persistent revocation, interrupted pairing, re-pairing without grants, provider termination, restart and three-peer isolation.

2.4 · Direct private IPv4 requires --lan. Optional mDNS advertisement and one-shot discovery are restricted to a selected interface. Four pure filtering and validation tests passed. No multicast or LAN traffic was exercised. Manual dialing remains independent.

2.5 · Identity initialization now refuses orphaned trust or pending records. Remote cancellation, certificate mismatch and private-address policy tests added. Strict checks and release build passed. 35 default tests and 5 opt-in tests passed, with the network suite repeated three times and no residual Orbit processes. Release benchmarks recorded using generated files and private temporary homes.
