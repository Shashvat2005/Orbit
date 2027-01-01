# Persistent copies

Use generated sandbox slots only. A node runs in the foreground until stopped. An accepted job can outlive every observer. Restart the owner with the same profile after a crash or reboot. Nothing installs a service or restarts it automatically.

## Run the three-node proof

From the checkout root, use a Mac with the workspace toolchain.

```sh
source scripts/env.sh
cargo build --release --locked
python3 -B scripts/three_nodes.py
python3 -B scripts/three_nodes.py --extended
```

Each invocation owns a temporary HOME and three named profiles with disposable keys. The [executable walkthrough](../scripts/three_nodes.py) performs the following steps.

1. Initialize A, B and C, start foreground nodes on ephemeral loopback ports and approve all three pairings by fingerprint.
2. Create generated shares. Grant A and C read access on B and A write access on C. Register B's current endpoint locally at C.
3. Generate an 8 MiB source. A submits a rate-limited job to C and reads live progress. The accepted UUID is durable at C.
4. Kill A's actual watch process and node after a nonzero checkpoint, before completion. Leave both endpoints running. Wait at C for completion.
5. Restart A and query the same UUID at C. Compare destination bytes with the original. Check that B sent exactly 8 MiB, C received exactly 8 MiB and A recorded no file payload. These counters exclude TLS and control bytes.
6. Stop and reap the child processes, then remove only this invocation's temporary home. The extended run also exercises lost replies, uploads, downloads, access denial, revocation and endpoint termination.

## Which process does what

| Operation | Initiator and observer | Source | Owner, executor and destination | Required access |
| --- | --- | --- | --- | --- |
| Local copy | C | C | C | Local read and write |
| Remote same-host copy | A | C | C | C grants A source read and destination write |
| Download | C | B | C | B grants C read, C owns a writable destination |
| Upload | A | A | C | A grants C read, C grants A write |
| Direct host-to-host | A | B | C | B grants both C and A read, C grants A write |

All distinct participating hosts pair directly. A can close after C accepts a B-to-C job. For an upload A is also the source, so its provider must stay available or later return. Source and destination share IDs are meaningful only on their respective hosts. Trust is bilateral. The source rechecks its own grants independently of the owner's acceptance.

## Command reference

Use the profile and test-store conventions from [two nodes](TWO-NODES.md). These examples assume generated fixtures. Each line runs on the indicated host. The path arguments are relative to their share. Use an empty quoted string for the source root and always name a destination. Variables such as `B_FP` and `B_ADDR` refer to the paired certificate fingerprint and current listening address.

```sh
# C configures the route locally. Refresh it if B changes address.
orbit transfers route "$B_FP" "$B_ADDR"
# C pulls a file or directory from B.
orbit transfers submit "$B_SHARE" trip "$C_SHARE" backup --source "$B_FP" --id "$JOB"
# A controls C, using a different job UUID and destination.
orbit remote "$C_FP" "$C_ADDR" transfers submit "$B_SHARE" trip "$C_SHARE" archive --source "$B_FP" --id "$OTHER"
orbit remote "$C_FP" "$C_ADDR" transfers watch "$OTHER" --interval-ms 500
# C can inspect and control its own jobs directly.
orbit --json transfers list --offset 0
orbit transfers inspect "$JOB"
orbit transfers items "$JOB" --offset 0
orbit transfers pause "$JOB" --request-id "$REQUEST"
orbit transfers resume "$JOB"
orbit transfers retry "$FAILED_JOB" --policy keep-both
orbit transfers cancel "$UNWANTED_JOB"
orbit transfers history
orbit transfers traffic
```

Omit `--source` when both shares are on the owner. To upload, C configures a route to A, then A submits through `remote C_FP C_ADDR` with `--source A_FP`. To observe or control remotely use the same `remote` prefix. Only the original initiator with continuing authority and the owner can do so. Routes and profile-wide traffic are local-only.

- Generate a fresh UUID **before** submission if the response could be lost. Replay precisely the same `--id` and arguments to obtain current status. A changed request under that UUID fails. Use a distinct `--request-id` per control and reuse it for retransmission. Without flags the server generates IDs, so a lost response can require looking through list or history. Repeating a control with its original ID cannot undo later work.
- An exit code of zero means the command succeeded. Inspect the returned state for job success. `--json` emits a single object or array, and watch emits one object per changed observation. Stop watching without cancelling. List, history and items return up to eight entries per page. Increment offsets by eight. Revoked jobs are filtered from remote results.
- `--rate BYTES_PER_SECOND` defaults to unlimited. Pacing is per file in bounded bursts of at most a checkpoint or a second of data. `--checkpoint-kib` accepts 256–16384 and defaults to 4096. `node start --jobs N` allows 1–4 workers, default one.
- `read_bytes`, `network_received` and `written` count observed payload at the owner. They can include repeated work. Source `traffic.sent` records framed file data sent across jobs. These are range-level counters. An abrupt kill or failed sync can leave in-flight traffic uncounted. Only `checkpointed` describes trusted staged or published progress. `verified` counts fully verified published bytes. Speed is average bytes/s during the current file attempt. File ETA excludes final verification. Directory totals grow as items are prepared, so directory ETA stays unset.

## States and recovery

A writer transaction accepts a job and its root item as `queued`. Under the profile lease a worker claims it as `running`. The scheduler excludes simultaneous writers to the same destination share, simultaneous jobs from the same nonlocal actor and simultaneous pulls from the same source peer. It prefers fewer attempts, then older submissions. Individual files run sequentially. Long jobs can delay shorter ones on the same resource.

| State or event | Behavior |
| --- | --- |
| Pause | Persist an intent for a running worker or immediately pause idle work. Await `paused` before detaching anything. A previously paused job stays paused at startup. Resume revalidates the job. |
| Cancel | Stop at a safe boundary and record `cancelled`. Never remove sources or published siblings. Private stages remain. A publication that already won the race can finish. |
| Network or storage failure | `waiting_network` or `waiting_storage` retries after 1, 2, 4, 8, 16, 32, 32 and 32 seconds on the owner clock. Durable progress resets the consecutive failure count. Refresh routes or restore original storage. |
| Authorization failure | `waiting_authorization` needs intervention. Old pairing or grant generations cannot be refreshed by editing an existing job. Review grants and start a new job if the generation changed. A TLS handshake failure can look like an unreachable endpoint. |
| Name conflict | Default `fail` records the failed item. `skip` omits that entry or whole subtree. `keep-both` tries numbered siblings, up to 1000. `ask` waits in `conflict` for `resume --policy …`. A concurrent claimant can still force a conflict at rename. No merging or replacement. |
| Terminal result | `completed` can include explicitly skipped items. `partial` records both successes and failures. `failed` includes exhausted retries. Retry requeues failed entries and leaves completed ones intact. A changed, pinned source requires a fresh job. |
| Crash | Reclaim abandoned `running` records only under the exclusive lease. Honor pending pause/cancel first. Reconcile each runnable item before continuing. Inspect completed jobs durably even after losing the last reply. |

## What survives a crash

1. Recheck owner, live peer pairing, grant revisions, share, volume marker and local directory identities. Pin a source version from device, inode, length, change and modification times and remote grant stamps. Metadata checks do not give an atomic filesystem snapshot.
2. Reserve remaining space under the catalog writer, accounting for other workers and a 64 MiB margin. External writers can still race. Create private random staging names outside all shares. Sync the staging directory and bind the stage and destination parent to their observed identities.
3. Pull one range at a time through 64 KiB buffers. Compare the BLAKE3 digest of a synced, reread range with the source digest. Commit its cumulative prefix digest and 64-bit offset together. Received or buffered bytes alone never advance it.
4. On resume, rehash the prefix locally. Discard trailing bytes only on an identified job stage. Restart from zero on missing, shortened or corrupt content or lost digest. Fail closed on a substituted object, missing provenance or incompatible source version.
5. Reread the complete file, check its length and cumulative digest, preserve eligible modification time and sync. Commit `publishing`, recheck the source, then revalidate local authorization and parent binding under the writer lock. Rename with no replacement, sync both directories and commit the item result. An interrupted publish with the stage gone requires matching destination identity and file digest. A matching name alone never proves success.
6. Never delete a source. A future move needs an independently authorized cleanup transaction. There is no automatic collection of orphaned, cancelled or failed job stages. They consume private disk space. Do not manually remove stages from an active profile.

## Folder and platform limits

Folder creation also uses a bound private stage and exclusive rename. A published folder may contain only some children until the job completes. Enumeration commits up to 64 names and cursor progress together. Files are eligible before the next page. The source rechecks directory version and an ordered prefix digest when resuming enumeration. Replaying the prefix trades extra directory reads for bounded memory. Very wide directories cost more than a long-lived native cursor.

Include hidden names and empty entries. Preserve UTF-8 spelling. Reject traversal, common Windows device names, trailing dots or spaces, control characters and incompatible punctuation. Invalid native encoding and unsupported path limits can stop a directory page. Links, multiply linked files, special objects and recursive destinations are refused. Preserve regular-file modification time to seconds where supported for nonnegative timestamps. Ownership, modes, ACLs, xattrs, resource forks, creation times, directory times and sparse layout are outside this copy contract. Filesystem case and normalization aliases meet the same exclusive publication rule.

The limits are 1 TiB of discovered file sizes and 250,000 items per job, 64 active jobs per profile, eight per remote initiator, 50,000 job records and 4096 control IDs per job. These are safety bounds. The measured scale is in [results](PHASE-3-RESULTS.md). The legacy `remote download` is still a separate 64 MiB one-shot operation.

The sandbox stages and publishes on one macOS data filesystem. Neither a successful write, a cache-backed reread, SQLite FULL nor directory sync proves survival of sudden power loss. APFS hardware flush behavior, actual reboot and removable media were not tested. Linux filesystems need no-replace and directory-sync validation. exFAT needs independent identity, timestamp, case and interruption tests. NTFS needs native handle, reparse-point, flush and exclusive rename support. No cross-volume rename fallback is offered. Physical-volume staging and portable metadata fidelity are Phase 3C work.
