# Orbit

Orbit is a local-first personal storage network in development. This release is a **macOS storage development kit**. It reads the OS mount table and works with generated sandbox volumes. There is no background service or remote file access.

## Build and run

Use an Apple Silicon Mac with Xcode command line tools, stable Rust and CMake for the test dependencies. This checkout also has a private, ignored Rust install. The environment script uses it when present and otherwise leaves the shell unchanged.

```sh
source scripts/env.sh
cargo build --release --locked
target/release/orbit --help
target/release/orbit doctor
target/release/orbit volumes list
target/release/orbit --json device info
```

Commands create a private `$HOME/.orbit-dev` catalog on the Mac's data filesystem. The mounted filesystem list can contain local paths. Keep it private. Mount records never become shares automatically.

## Try a copy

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

Add `--json` for scripts. Results go to stdout and errors to stderr. Exit codes are 0 success, 2 usage or limits, 3 missing, 4 denied, 5 conflict or duplicate, 6 storage or catalog failure, 7 unsupported, 8 changed or unverifiable data, 9 published with uncertain sync, and 130 cancelled.

## Development

Run `./scripts/check.sh`. See [tests and measurements](docs/TESTING.md), [architecture](docs/ARCHITECTURE.md), [security](docs/SECURITY.md), [roadmap](docs/ROADMAP.md) and [current handoff](PROGRESS.md).
