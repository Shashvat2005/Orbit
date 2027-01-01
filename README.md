# Orbit

Orbit is a local-first personal storage network in development. Phase 3H supports **persistent, verified copies between generated sandbox shares** on macOS. Keep personal data and physical drives out of this prototype. A foreground node can serve authorized profiles on loopback or an explicitly selected private IPv4 address. No background service is installed.

Start with the [two-node walkthrough](docs/TWO-NODES.md). It creates disposable profiles, pairs them, verifies a download, revokes trust and cleans up. No Keychain or LAN access is needed.

## Build and run

Use an Apple Silicon Mac with Xcode command line tools, stable Rust and CMake for native dependencies. This checkout also has a private, ignored Rust install. The environment script uses it when present and otherwise leaves the shell unchanged.

```sh
source scripts/env.sh
cargo build --release --locked
target/release/orbit --help
target/release/orbit doctor
target/release/orbit volumes list
target/release/orbit --json device info
```

Commands create a private `$HOME/.orbit-dev` catalog on the Mac's data filesystem. The mounted filesystem list can contain local paths. Keep it private. Mount records never become shares automatically.

## Profiles and credentials

Without a profile the original catalog stays in place. Add `--profile NAME` to isolate a new catalog. Opening a catalog upgrades v1–v7 to v8 and retains existing identities, shares, pairing records, grants and transfer jobs. Earlier binaries reject v8. Old jobs retain their recorded outcome. Migration never infers a full digest from a checkpoint or scans old destinations. Starting a node enables SQLite WAL for its profile. Review any prior peer write grants before starting it. Those grants now authorize incoming copy jobs. Preserve a consistent backup before upgrading a valued development catalog.

Creating real credentials requires explicit `device init --keychain` on macOS. `--test-store` selects disposable plaintext files only under an isolated temporary home. Never use those test keys for valuable data. See [identity and pairing](docs/decisions/004-identity.md).

## Explore the destination catalog

Run `orbit history list`, `orbit history inspect JOB` or `orbit history search --extension jpg` on the destination profile. Use `orbit catalog stats` for a summary, `orbit catalog duplicates` for logical estimates and `orbit catalog locate DIGEST --live` for metadata probes. Only `orbit catalog verify LOCATION` explicitly rechecks the bytes at a known location. An authorized controller can reconnect with `orbit remote PEER ADDRESS transfers events JOB`.

The catalog covers durable publications known to this profile. Offline and stale observations can remain visible. Matching hashes alone establish neither provenance nor backup safety. See the [disposable walkthrough and semantics](docs/CATALOG.md) and [measured results](docs/PHASE-3H-RESULTS.md).

## Try persistent transfers

```sh
source scripts/env.sh
cargo build --release --locked
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
```

The first script creates three independent loopback nodes, pairs and grants them, starts a B-to-C copy from A, kills A and checks the completed bytes after reconnecting. The second exercises local pause, volume substitution, corruption and cancellation. Both clean up disposable homes.

`orbit transfers submit FROM_SHARE FROM_PATH TO_SHARE TO_PATH` queues a copy on the destination. Its `node start` process executes it and recovers pending jobs after restart. Use `transfers inspect ID`, `watch ID`, `pause ID`, `resume ID`, `retry ID` and `cancel ID` at the owner. A successful submit confirms queue acceptance. Check completion separately. See [transfer commands and recovery](docs/TRANSFERS.md) and [Phase 3P measurements](docs/PHASE-3P-RESULTS.md).

Phase 3P completed a generated 10,000-file download in 57.88 s on one M2 Pro Mac, down from 487.83 s in Phase 3. Small sibling files share transactions and directory syncs. Each file still has its own verified private stage and exclusive rename. The default checkpoint stays at 4 MiB. Larger overrides trade replay for throughput. [Run the benchmarks and crash tests](docs/TESTING.md#phase-3p).

## Try a one-shot local copy

Run once with a fresh slot name. The following shell session uses Python 3 only to read the JSON IDs. All data stays inside Orbit's private sandbox.

```sh
orbit_bin=./target/release/orbit
volume=$("$orbit_bin" --json sandbox register demo --sample | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
share=$("$orbit_bin" --json shares add "$volume" --write | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
"$orbit_bin" volumes inspect "$volume"
"$orbit_bin" browse "$share" --limit 50
"$orbit_bin" stat "$share" hello.txt
"$orbit_bin" copy "$share" hello.txt "$share" verified.txt
"$orbit_bin" status
```

Omit `--write` for read-only access. Copies can target another writable sandbox share. Ctrl-C requests cancellation until publication. Existing destinations always cause a conflict. No source cleanup is offered.

Use `shares list` to recover a share ID, `shares revoke SHARE_ID` to withdraw access and `sandbox unregister VOLUME_ID` to forget the registration and its grant. Files and the marker remain. Register the same slot without `--sample` to recognize it again, then create a fresh grant.

The empty path lists the share root. Use `--offset` with the returned `next_offset` for a static directory. Order is native and may change between calls. Pages contain 1–512 requested entries. CLI skipping is capped at 100,000. For sustained enumeration use the Rust cursor.

Add `--json` for scripts. Results go to stdout and errors to stderr. Exit codes are 0 success, 2 usage or limits, 3 missing, 4 denied, 5 conflict or duplicate, 6 storage or catalog failure, 7 unsupported, 8 changed or unverifiable data, 9 published with uncertain sync, 10 network or protocol error, 11 credential or invitation error, and 130 cancelled.

## Development

Run `./scripts/check.sh`. See [tests and measurements](docs/TESTING.md), [architecture](docs/ARCHITECTURE.md), [security](docs/SECURITY.md), [roadmap](docs/ROADMAP.md) and [current handoff](PROGRESS.md).
