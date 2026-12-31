# Orbit architecture

Every desktop can eventually host selected storage, browse authorized peers, initiate transfers and execute accepted jobs. Mobile devices only consume storage and coordinate jobs. There is no master, cloud account requirement or mandatory replicated dataset. A file requires a reachable host with accessible storage. Display any cached metadata separately from live results.

## What runs today

- `orbit-cli` is a short-lived process. Clap handles arguments, Serde formats results, and Ctrl-C requests cooperative cancellation.
- `orbit-core` contains domain types and a synchronous engine. No global runtime, network task, index or shared mutable singleton. Inject a temporary home for tests. `MountProvider` supports real and simulated snapshots.
- `mounts.rs` takes a read-only [getfsstat](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/getfsstat.2.html) snapshot with MNT_NOWAIT through libc. It includes system mounts, type, cached capacity and flags. Counts and capacity can change. The snapshot never feeds the sandbox registration path.
- `registry.rs` matches local records to immediate sandbox slots, up to 128. It checks a versioned portable marker and a separate local binding. Registration, grant and publication checks serialize with catalog writes. SQLite and filesystem operations have distinct failure boundaries.
- `fs.rs` and `browse.rs` resolve native names from open directories with [rustix](https://docs.rs/rustix/latest/rustix/fs/). A cursor holds one directory stream, at most one lookahead name and a bounded page. CLI offset skips are linear. No recursive preprocessing. A missing entry can carry its own error.
- `copy.rs` preflights space, hashes a bounded stream, syncs and rereads staging, revalidates both grants, file identity and metadata, then uses an exclusive rename and syncs the directories. Only regular files qualify. See [limitations](SECURITY.md).
- `db.rs` and `schema.sql` own schema v1. The [storage ADR](decisions/001-engine.md) covers durability. [Connectivity](decisions/002-connectivity.md) separates the test probe from future networking.

## Deployment boundary

In Phase 4 a per-user Rust daemon owns the single catalog, peer sessions and transfer execution. Flutter and the CLI become clients of a bounded, versioned local IPC protocol. Plan per-user sockets and OS peer checks on Unix, restricted named pipes on Windows, request IDs, cancellation, event resubscription and explicit version negotiation. Service installation requires opt-in. A Dart or Flutter bridge may wrap the IPC client or a mobile client library. Avoid giving it independent database or worker ownership. [Flutter platform channels](https://docs.flutter.dev/platform-integration/platform-channels) are an option for native pickers and permissions.

Add a bounded blocking pool and queue before running filesystem or SQLite work from Tokio. There is no benefit to an async runtime in the current serial CLI. The desktop accepting a job must persist it before acknowledging it. Same-host copies stay local. Across hosts the authorized endpoints stream directly or via an encrypted relay. A controller can leave once the job is durable.
