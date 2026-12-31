# Development sequence

| Phase | Deliverable and decision gate |
| --- | --- |
| 0–1 | Complete on macOS within sandbox limits. Architecture, native mount snapshots, catalog, portable identity simulation, browsing, verified copy and opt-in TLS experiment. |
| 2 | Device identity, explicit pairing and authenticated LAN control. Start with credential lifecycle, recovery, revocation and per-peer share grants. Test rejection, replay, duplicate requests and offline operation on isolated nodes before enabling LAN discovery. Gate each new storage adapter on containment tests. |
| 3 | Durable transfer acceptance, chunk checkpoints, pause/resume, flow control, progress, throttling, conflicts, integrity and crash recovery. Test real exFAT only with permission. A move requires independently authorized cleanup after rechecking the source and verified destination. |
| 3.5 | Impeccable project context, brand and logo directions, three rendered desktop and mobile concepts, critique and user selection. Establish DESIGN.md and Flutter tokens. Follow the [design brief](DESIGN-BRIEF.md). |
| 4 | Independent desktop daemon, authenticated local IPC, desktop Flutter application, mount events and native adapters. Validate job survival after UI closure. |
| 5 | Internet P2P, encrypted relay fallback, outage behavior and egress budgets. |
| 6 | iOS and Android client-only interfaces, permissions and platform-specific background constraints. |
| 7 | Photo archival, originals and associated resources, verification and separately confirmed cleanup. |
| 8 | Unified search and optional incremental, interruptible indexing. Browsing stays independent of indexing. |
| 9 | Selective redundancy and distributed storage with explicit user policy. |
| 10 | Performance, accessibility, platform consistency, commercial readiness and full Impeccable audit. Use Impeccable throughout frontend phases. |
