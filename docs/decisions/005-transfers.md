# ADR 005 · Destination ownership and sequential checkpoints

**Accepted for the generated sandbox.** The host publishing a copy owns the only authoritative job. It has local knowledge of its storage, name conflicts, capacity and durable prefix. It can resolve an uncertain rename without asking a controller to reconstruct distributed state. An upload therefore requires the sender to serve an explicitly granted source. Data goes directly to the destination. A controller never lends its credentials.

Each profile has one listener lease and a fixed pool of blocking workers. The job UUID identifies acceptance, the item UUID identifies work, and the job plus monotone attempt number identifies an execution. A separate request UUID protects each control from replay. The owner acknowledges a submission after the transaction commits. No distributed transaction, exactly-once delivery or cross-host commit protocol is implied.

The local catalog migrates in order to v3. A new catalog retains the journal default from [ADR 001](001-engine.md) until server start. Serving profiles enable write-ahead logging for frequent durable updates with concurrent observers. Use FULL synchronous commits, fullfsync and checkpoint_fullfsync. In a 50-file release smoke copy, switching to WAL took elapsed time from 6.69 s to 2.90 s. We then grouped stage creation, capacity reservation and initial metadata in one bounded transaction. Keep the database and sidecars together.

Use a single contiguous verified prefix, a BLAKE3 digest and a version token per file. A chunk map would add state and ordering rules without benefiting a sequential writer. Each 64 KiB network frame is independent of the chosen persistence interval. The 4 MiB default limits the usual interrupted-range replay. Larger intervals were faster in this lab. Rehashing a good prefix costs a local read on restart. Detecting damage restarts that file from zero.

The profile owns its private stages on the destination filesystem. Publication uses an exclusive rename after committing an intent. The final directory sync and item commit can fail independently. Recovery must identify the same object and verify its digest before recognizing an earlier successful rename. Retain cancelled and ambiguous private artifacts. Future moves require a separately authorized cleanup record, source generation check and adequate evidence of destination durability.

See [operations](../TRANSFERS.md) and [measured costs](../PHASE-3-RESULTS.md).
