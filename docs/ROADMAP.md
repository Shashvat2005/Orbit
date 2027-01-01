# Development sequence

| Phase | Deliverable and decision gate |
| --- | --- |
| 0–1 | Complete on macOS within sandbox limits. Architecture, native mount snapshots, catalog, portable identity simulation, browsing, verified copy and opt-in TLS experiment. |
| 2 | Implemented and verified on loopback with disposable profiles. Native macOS Keychain, physical LAN and multicast validation remain open. See [the two-node guide](TWO-NODES.md). |
| 3.1 | Durable destination-owned queue, request replay and schema migration. |
| 3.2 | Sequential checkpoints, private staging, cumulative BLAKE3 verification and recoverable publication. |
| 3.3 | Authorized upload and download jobs over mutual TLS with reconnect and grant checks. |
| 3.4 | Independent three-node transfer and same-host copy controlled by a peer. |
| 3.5 | Incremental directories, explicit conflicts, partial success and failed-item retry. |
| 3.6 | [Failure injection, bounded release measurements and operational limits](PHASE-3-RESULTS.md). The Phase 3 gate covers the macOS sandbox and loopback. |
| 3P | [Profiling, small-file groups, bounded streaming and checkpoint replay](PHASE-3P-RESULTS.md). Validated on generated macOS loopback workloads. Keep the 4 MiB default pending cross-platform evidence. |
| 3H | [Catalog and transfer intelligence](CATALOG.md). Complete for generated sandbox storage. Includes destination history, scoped location and duplicate queries, explicit integrity checks, statistics and [validation through one million records](PHASE-3H-RESULTS.md). |
| 3C | Cross-platform compatibility validation. Start with Linux build and generated fixture tests. Validate Windows name/reparse handling, native credentials, storage identity, sync, locking, no-replace behavior and restart on each target. Keep physical storage testing separately authorized. |
| 3D | Impeccable project context, brand and logo directions, three rendered desktop and mobile concepts, critique and user selection. Establish DESIGN.md and Flutter tokens. Follow the [design brief](DESIGN-BRIEF.md). |
| 4 | Independent desktop daemon, authenticated local IPC, production desktop Flutter application, mount events and native adapters. Validate job survival after UI closure. |
| 5 | Internet P2P, encrypted relay fallback, outage behavior and egress budgets. |
| 6 | iOS and Android client-only interfaces, permissions and platform-specific background constraints. |
| 7 | Photo archival, originals and associated resources, verification and separately confirmed cleanup. |
| 8 | Distributed catalog synchronization with explicit authority, privacy and conflict handling. Keep browsing independent of indexing. |
| 9 | Storage redundancy and recovery with explicit user policy. |
| 10 | Performance, accessibility, platform consistency, commercial readiness and full Impeccable audit. Use Impeccable throughout frontend phases. |
