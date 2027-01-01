# Phase 3H validation · 2027-01-01

## Release transfers

Apple M2 Pro, 16 GiB, macOS 27.0.1, Rust 1.101.0. The baseline is a separate locked release build from `git archive phase-3p` at `dccbad0`. The candidate includes history triggers, catalog publication, explicit verification and grouped read instrumentation. Subsequent query planning and legacy migration changes affect reads and upgrades only. Both use the same generated fixtures, release settings, 4 MiB checkpoints and disposable loopback profiles. The destination owns execution. Each sample includes submission and polling and passed destination SHA-256 comparison. The complete matrix and follow-up pairs had 58 verified transfer samples.

The first three rows are downloads of flat directories. Each other row transfers one regular file. Columns show Phase 3P → Phase 3H. Times, rates and destination CPU are medians per workload. CPU is relative to one core. RSS is the largest sampled destination process value across the workload, so short peaks can be missed. CPU samples depend on process accounting and polling. These are local observations on one machine.

| Workload | Runs per build | Seconds | Δ | Files/s | MiB/s | Peak RSS MiB | CPU % |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 × 1 KiB | 3 | 0.597 → 0.598 | +0.1% | 167.5 → 167.3 | 0.164 → 0.163 | 13.17 → 14.48 | 15.1 → 16.1 |
| 1,000 × 1 KiB | 3 | 4.784 → 4.747 | -0.8% | 209.0 → 210.7 | 0.204 → 0.206 | 14.28 → 16.72 | 18.0 → 18.9 |
| 10,000 × 1 KiB | 1 | 49.094 → 50.574 | +3.0% | 203.7 → 197.7 | 0.199 → 0.193 | 14.59 → 16.67 | 17.5 → 18.6 |
| Local 64 MiB | 3 | 0.406 → 0.444 | +9.4% | 2.464 → 2.253 | 157.7 → 144.2 | 11.48 → 12.25 | 46.2 → 42.8 |
| Download 64 MiB | 3 | 0.577 → 0.583 | +1.1% | 1.733 → 1.715 | 110.9 → 109.8 | 12.92 → 14.09 | 32.4 → 32.6 |
| Upload 64 MiB | 3 | 0.534 → 0.559 | +4.7% | 1.874 → 1.790 | 120.0 → 114.6 | 13.42 → 14.45 | 33.9 → 34.0 |
| Direct 64 MiB | 3 | 0.569 → 0.572 | +0.6% | 1.757 → 1.747 | 112.4 → 111.8 | 13.94 → 15.06 | 31.7 → 35.6 |
| Download 256 MiB | 1 | 1.686 → 1.882 | +11.6% | 0.593 → 0.531 | 151.8 → 136.0 | 12.88 → 13.19 | 42.1 → 39.9 |
| Download 1 GiB | 1 | 7.042 → 6.851 | -2.7% | 0.142 → 0.146 | 145.4 → 149.5 | 12.56 → 12.06 | 41.9 → 42.9 |

The 1,000-file samples spanned 4.722–5.423 s before and 4.699–4.963 s after. The single 10,000-file comparison added 1.480 s. Single shots cannot establish an overhead bound. The earlier 3H.2 smoke measurements (0.635 → 0.654 s, 5.054 → 5.170 s and 0.164 → 0.156 s for 100, 1,000 and one 8 MiB file) were separate runs before history integration.

### Investigating the two cases over 5%

Four fresh pairs per workload, alternating which binary ran first, tested whether the initial changes repeated. Each pair used isolated profiles. For the 256 MiB download the initial +11.6% shrank to +0.3% at the paired-run medians. The local 64 MiB result reversed. There is no reproducible >10% regression in these samples. The variation is too large to attribute small differences to the catalog or guarantee a sub-5% result on other storage.

| Case | Phase 3P seconds | Phase 3H seconds | Median seconds | Median owner engine ms |
| --- | --- | --- | ---: | ---: |
| Local 64 MiB | 0.475, 0.494, 0.477, 0.392 | 0.472, 0.465, 0.383, 0.382 | 0.476 → 0.424 | 365.6 → 351.7 |
| Download 256 MiB | 1.884, 1.880, 1.747, 1.756 | 1.753, 1.859, 1.841, 1.806 | 1.818 → 1.823 | 1,684.2 → 1,704.5 |

### Persistence and readback

Worker counts are per-job medians and matched across builds. Explicit writer transactions count `writer_lock` calls. Commit spans include the scalar auto-committed intent. Counts cover the profiled job, excluding idle traffic, separate CLI processes, internal SQLite flushes and provider work. Sync counts cover stage files and directories. Group readbacks count complete member passes, one per member by Phase 3P source inspection and a counter following successful group verification in 3H. Scalar reads count 256 KiB blocks across checkpoint verification and final readback. Neither path adds a data pass, sync or per-file transaction. The final column is the candidate worker time in the item-and-catalog finish span, including the existing item update.

Main database and WAL growth show signed KiB deltas summed over samples, measured on C around each job while the node runs. Reuse of WAL space and checkpoint timing affect the result. Zero main-file growth can mean the changes are still in WAL. Growth includes scheduler rows and repeated content. It does not measure physical writes.

| Workload | Writers | Commits | Syncs | Readbacks or blocks | Main growth KiB | WAL growth KiB | Finish ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 × 1 KiB | 17 | 17 | 115 | 100 | 0 → 0 | 1654 → 3428 | 2.37 |
| 1,000 × 1 KiB | 115 | 115 | 1099 | 1000 | 1652 → 4196 | 4027 → 4293 | 26.17 |
| 10,000 × 1 KiB | 1099 | 1099 | 10942 | 10000 | 5808 → 14180 | 4406 → 5158 | 343.64 |
| Local 64 MiB | 20 | 21 | 19 | 512 | 0 → 0 | 616 → 1002 | 0.07 |
| Download 64 MiB | 20 | 21 | 19 | 512 | 0 → 0 | 616 → 1002 | 0.11 |
| Upload 64 MiB | 20 | 21 | 19 | 512 | 0 → 0 | 616 → 1006 | 0.11 |
| Direct 64 MiB | 20 | 21 | 19 | 512 | 0 → 0 | 616 → 1002 | 0.09 |
| Download 256 MiB | 68 | 69 | 67 | 2048 | 0 → 0 | 595 → 720 | 0.27 |
| Download 1 GiB | 260 | 261 | 259 | 8192 | 0 → 0 | 2140 → 2269 | 1.02 |

## Generated metadata

Each scale starts a fresh process and v8 temporary profile with one granted volume. A job contains 1,000 synthetic file items, and every two files share one BLAKE3 object. Paths and UUIDs are deterministic. Each item has a completed transition, location and publication. No physical payloads or explicit recheck rows are generated. Batches use 1,000 items with foreign keys, FULL synchronous, a 1,000-page WAL auto-checkpoint and a hard page limit. Numbers below are measured. Different path lengths, identity reuse, failed attempts, checks and random UUID insertion patterns will change the footprint.

SQLite `dbstat` supplies table and index page bytes, including autoindexes. Main size is after a truncating checkpoint. WAL is its allocated length just before that checkpoint, starting empty. RSS is the whole process high-water mark from macOS `/usr/bin/time -l`, including metadata generation. Per-object and per-location costs include their own indexes. Publication, existing transfer item and new history event costs are per file, with the event column also amortizing job events. The final column is all main-file growth over the empty registered profile divided by item count.

| Items | Main B | Index B | WAL B | RSS MiB | B/object | B/location | B/publication | B/item | B/events | Net B/file |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 1,634,304 | 851,968 | 1,520,312 | 12.55 | 147.5 | 274.4 | 233.5 | 581.6 | 290.8 | 1376.3 |
| 10,000 | 14,045,184 | 7,208,960 | 5,854,552 | 15.00 | 124.5 | 265.4 | 216.7 | 569.3 | 272.0 | 1378.7 |
| 100,000 | 139,399,168 | 71,806,976 | 7,222,392 | 16.19 | 121.3 | 267.1 | 220.2 | 569.0 | 274.1 | 1391.4 |
| 1,000,000 | 1,399,406,592 | 723,017,728 | 8,400,712 | 15.50 | 122.1 | 267.9 | 223.8 | 569.9 | 275.6 | 1399.1 |

The empty registered profiles occupied 258,048 bytes. Generation took 0.10, 0.90, 10.22 and 123.79 seconds respectively. At one million items, 500,000 content objects contributed their own index and table pages. The 1,399,406,592-byte database includes existing transfer tables and 723,017,728 bytes of indexes. Row costs are page averages for this distribution. The timings precede a final v4-only snapshot migration refinement and a concurrent-verifier guard. Neither changes the layout, populated query plan or transfer write path. No extrapolation is used.

### Query latency in milliseconds

Fresh profile initialization and populated reopen are individual observations. Each query is the median of three calls through the release Rust API including JSON construction, with normal cache reuse. Startup is separate from CLI process overhead. Pages request 50 rows or as many as exist. The deep page starts 50 items before the end. Digest lookup includes prior publications and an eligible-copy aggregate. Inspect and lookup resolve attachment state without reading file contents.

| Items | Init | Reopen | Recent jobs | First items | Deep items | Digest | Location | Duplicate groups | Stats |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 24.881 | 0.526 | 0.097 | 0.401 | 0.418 | 0.424 | 0.293 | 0.640 | 3.004 |
| 10,000 | 15.831 | 0.488 | 0.160 | 0.369 | 0.921 | 0.401 | 0.273 | 0.602 | 30.121 |
| 100,000 | 17.306 | 0.526 | 0.461 | 0.371 | 7.815 | 0.417 | 0.278 | 0.686 | 342.096 |
| 1,000,000 | 14.486 | 1.085 | 0.490 | 0.390 | 77.861 | 0.458 | 0.285 | 0.635 | 3,554.921 |

### Query plan findings

With v7 SQLite could start at the shared algorithm prefix of the content identity index. A digest lookup at one million records then took 36.31 ms. Grouping built a temporary tree for the whole catalog before returning the first 50 groups, taking 14.09 s. V8 keeps publication lookup ahead of object expansion with a constrained join order. The representative `EXPLAIN QUERY PLAN` now shows indexed algorithm/digest selection, `publications_by_content` and primary-key object expansion. A location uses `publications_by_location`, including its check for superseding publications. Latest verification uses the publication/sequence indexes. Recent jobs stream in `jobs_created` order. The job event page uses `events_by_job`.

Duplicate pages stream by content ID with distinct-binding work per group. The synthetic data has a pair for every object. A sparse or duplicate-free catalog may require traversing all eligible groups. A full stats request necessarily aggregates all authorized heads. Use it on demand. The former million-item deep offset expanded every skipped item and took 777 ms. Selecting row IDs before joins reduced that to 78 ms, still linear. Indexed point lookup timings do not describe filename searches or large filtered offsets.

Run the [reproduction commands](TESTING.md#reproduce-the-catalog-measurements) to generate the raw JSONL, query plans and page sizes locally. No traces, runtime databases or keys are under version control.

## Regression and recovery evidence

Formatting, strict Clippy on all targets, locked release, 70 default tests and 5 opt-in Rust tests passed. The [test guide](TESTING.md) contains the exact commands. The 3H suite exercises all 32 scenario categories from the phase brief with generated fixtures.

| Cases | Evidence |
| --- | --- |
| 1–5 | Rust catalog tests cover repeated content, different filenames and volumes, same-name replacements, empty files and multiple jobs. |
| 6–10 | Recovery and checkpoint kills, cancellation, dropped completion replay and grouped interruption verify publication and history cardinality. |
| 11–18 | The sandbox tests modify and remove files, swap slots, restore a volume in a renamed slot, clone its marker and deny unsafe entries. The old expected digest remains intact. |
| 19–24 | The three-node and catalog labs check revocation, permission downgrade, foreign inspection, scoped lookup and aggregates, device rename, deep pages, legacy null and prefix hashes, grant removal and migration rollback. |
| 25–27 | Rust callbacks cancel and replace files mid-read. The CLI lab checks job totals for 300 files plus one directory and pages all file IDs without repeats. |
| 28–30 | The controller and observer are killed while the destination receives 8 MiB directly from a distinct source. The owner records completion before the controller rejoins. Only the authorized initiator retrieves the restricted event page. |
| 31–32 | The CLI lab reads partial statistics during grouped publication. Tests distinguish stale, offline, changed, missing, unstable and inaccessible observations and ensure that a later inconclusive check cannot erase known change. |

Scalar and grouped fault injection aborts publication persistence after rename. The finish transaction rolls back item success, successful history events and publication evidence together. Reconciliation with the source offline reuses the original destination inode and verifies the expected full digest before committing once. The group lab checks the owner database at preparation, intent, rename and directory-sync kills, plus partial success on mutation and conflict. Its mixed-version case uses a Phase 3P v3 profile before upgrade. The seven general restart cases and all 12 checkpoint cases passed. Each checkpoint restart requested its first range at the durable offset. All generated child processes exited. The documented walkthrough ran against the locked release binary.

These are process interruptions and controlled filesystem changes. Physical power loss, removable drives, real LANs, other operating systems, production credentials, cross-device catalog synchronization and filesystem-specific space savings remain untested.
