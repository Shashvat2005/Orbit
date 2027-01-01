# Orbit architecture

Every desktop can eventually host selected storage, browse authorized peers, initiate transfers and execute accepted jobs. Mobile devices only consume storage and coordinate jobs. There is no master, cloud account requirement or mandatory replicated dataset. A file requires a reachable host with accessible storage. Display any cached metadata separately from live results.

## What runs today

- `orbit-cli` is a short-lived process except for foreground node and watch commands. Clap handles arguments, Serde formats results, and Ctrl-C stops a foreground node or exits an observer. Durable cancellation is a separate command.
- `orbit-core` contains domain types and a synchronous engine. No global runtime, background index or mutable singleton. Inject a temporary home for tests. `MountProvider` supports real and simulated snapshots.
- `mounts.rs` takes a read-only [getfsstat](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/getfsstat.2.html) snapshot with MNT_NOWAIT through libc. It includes system mounts, type, cached capacity and flags. Counts and capacity can change. The snapshot never feeds the sandbox registration path.
- `registry.rs` matches local records to immediate sandbox slots, up to 128. It checks a versioned portable marker and a separate local binding. Registration, grant and publication checks serialize with catalog writes. SQLite and filesystem operations have distinct failure boundaries.
- `fs.rs` and `browse.rs` resolve native names from open directories with [rustix](https://docs.rs/rustix/latest/rustix/fs/). A cursor holds one directory stream, at most one lookahead name and a bounded page. CLI offset skips are linear. No recursive preprocessing. A missing entry can carry its own error.
- `copy.rs` preflights space, hashes a bounded stream, syncs and rereads staging, revalidates both grants, file identity and metadata, then uses an exclusive rename and syncs the directories. Only regular files qualify. See [limitations](SECURITY.md).
- `db.rs` applies `schema.sql`, `network.sql`, `jobs/schema.sql`, `jobs/catalog.sql`, `jobs/history.sql`, `jobs/locations.sql`, `jobs/checks.sql` and `jobs/query_plan.sql` in one immediate transaction through v8. The [content catalog](CATALOG.md) is local to the destination profile. The [storage ADR](decisions/001-engine.md) covers durability. [Connectivity](decisions/002-connectivity.md) separates the test probe from future networking.

## Profile and network boundaries

`Engine::open_profile` keeps each profile's private catalog, storage slots, staging and credential namespace together. Local commands and short-lived server workers use independent SQLite connections. A directory lock prevents two listeners or an identity reset on a live node. Local status and stop use a private catalog row, with the lock distinguishing an abandoned row after failure. No management socket or file-based diagnostic log is created.

- `credentials.rs`, `identity.rs` and `trust.rs` implement [protected identity and bilateral approval](decisions/004-identity.md).
- `transport.rs`, `node.rs` and `wire.rs` provide [direct mutual TLS](decisions/003-direct-tls.md), capability and version checks, sequential request IDs and redacted errors. No connections are initiated by discovery.
- `remote.rs` authorizes queries, streams regular files and reuses local staging. The Phase 2 one-shot download retains its 64 MiB cap. Durable transfers add control, source metadata, listing and range requests. The client checks length and BLAKE3 against the authenticated response, rereads staging and verifies destination authority before publication.

## Destination-owned jobs

The [transfer decision](decisions/005-transfers.md) assigns the destination process exclusive execution. SQLite is the durable control plane. One-shot CLI commands change the queue or observe it. The CLI never carries data for a remote job. See [commands, roles and failure handling](TRANSFERS.md).

- `jobs/mod.rs` authenticates the caller, validates shares and records an immutable request plus mutable controls. Transactional triggers update per-job progress from item changes.
- `jobs/scheduler.rs` runs the bounded worker pool under the listener lease. Each worker has a separate connection. It claims one eligible job inside a writer transaction. The worker releases that lock before streaming. Short preparation and publication transactions also protect filesystem operations.
- `jobs/origin.rs` handles source descriptors, directory pages and verified ranges. The executor uses the same file path through the state machine for local and remote sources. A remote source uses a pinned, reusable Rustls session with direct grants.
- `jobs/stream.rs` binds each private stage to an inode, checks capacity, validates checkpoints and performs no-replace publication. File and directory sync boundaries are independent of the SQLite journal.
- `jobs/group.rs` groups 2–32 new, unthrottled sibling files up to 64 KiB each, with a total cap of the smaller of 1 MiB and the selected checkpoint. One ordered session sends individual frames and digests. Up to eight scoped verification workers divided across 1–4 configured job lanes sync and reread independent files. No shared database handles enter those threads. Three transactions register stages, record verified intents, then finish after exclusive renames and both directory syncs. The existing item state machine handles recovery.
- `jobs/catalog.rs` accepts only a complete verified readback. Its writer shares the result transaction with the item update, including grouped publication and post-rename reconciliation. The stable item UUID ties one publication to the existing job. No catalog API is exposed over the transport.
- `jobs/history.sql` captures immutable outcomes at existing acceptance, control and state transitions. The mutable scheduler is still authoritative for current state. `jobs/history.rs` reads bounded snapshots. The wire carries only authorized job-level events for the initiating principal, under the same validation as inspection.
- `jobs/locations.rs` and `jobs/statistics.rs` query the latest authorized destination evidence by stable volume and exact relative name. Attachment resolution is independent. `jobs/integrity.rs` streams explicit selections without a database lock over filesystem reads, then writes one bounded batch at a time. [Catalog semantics](CATALOG.md) describe freshness and failure handling.
- `jobs/profile.rs` collects optional, exclusive worker and provider timings only in disposable profiles. [The results](PHASE-3P-RESULTS.md) describe the comparison and sampling limits.

The `small_files` greeting capability is additive. Either side can still use Phase 3 ranges. The client rotates a session at sequence 250, age 90 s or 5 s since use. It keeps no cross-job socket pool. Ordinary streaming uses 256 KiB I/O buffers, 64 KiB protocol frames and at most four sequential 16 MiB ranges in one checkpoint. Only the digests and range boundaries accumulate. A larger logical interval never allocates a matching payload buffer. No schema change was needed.

## Deployment boundary

In Phase 4 a per-user Rust daemon owns the single catalog, peer sessions and transfer execution. Flutter and the CLI become clients of a bounded, versioned local IPC protocol. Plan per-user sockets and OS peer checks on Unix, restricted named pipes on Windows, request IDs, cancellation, event resubscription and explicit version negotiation. Service installation requires opt-in. A Dart or Flutter bridge may wrap the IPC client or a mobile client library. Avoid giving it independent database or worker ownership. [Flutter platform channels](https://docs.flutter.dev/platform-integration/platform-channels) are an option for native pickers and permissions.

Add a bounded blocking pool and queue before running filesystem or SQLite work from Tokio. Today at most eight blocking session threads run per listener. The desktop accepting a job must persist it before acknowledging it. Same-host copies stay local. Across hosts the paired endpoints stream directly. Any future relay belongs to Phase 5. A controller can leave once the job is durable.
