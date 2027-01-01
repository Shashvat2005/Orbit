# Phase 3P performance and recovery

**2027-01-01 · Apple M2 Pro, 16 GiB, macOS 27.0.1, Rust 1.101.0.** Generated sandbox files on the same Mac, disposable credentials and IPv4 loopback. The 10,000-file download fell from a historical 487.83 s to 57.88 s. The dominant cost was repeated synchronization per file. The larger checkpoint options improved sequential throughput, with a directly measured cost on interruption. Keep the 4 MiB default.

## What changed

| Download workload | Before | Phase 3P | Files/s before → after | Speedup | Less time |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 tiny files | 4.884 s | 0.867 s | 20.5 → 115.4 | 5.63× | 82.3% |
| 1,000 tiny files | 45.537 s | 5.997 s | 22.0 → 166.8 | 7.59× | 86.8% |
| 10,000 tiny files | 487.83 s | 57.878 s | 20.5 → 172.8 | 8.43× | 88.1% |

These are single end-to-end observations from `bench_transfers.py`, two configured job lanes, one flat directory, filename and content derived from each numeric index. The 1,000 and 10,000 cases contain 115,600 and 1,555,600 bytes. The first two baselines were rerun at `d543f72`. The last baseline is the [historical Phase 3 observation](PHASE-3-RESULTS.md#directories-capacity-and-memory), with its clock caveat. The long baseline was not repeated. Speedup divides old time by new time. Time saved divides the difference by old time. The 10,000-file throughput increase was about 743%.

### Matched 100 × 1 KiB comparisons

Median [minimum–maximum] in seconds over three release runs. Engine medians in milliseconds exclude the CLI and the wait for an idle worker to claim a job. Each fresh lab used the same grants, 4 MiB checkpoints and one job lane. A is the controller for direct B → C, and the sender for upload A → C. C is always the destination.

| Path | Instrumented Phase 3 | Phase 3P | Engine ms before → after | New files/s | Speedup | Less time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Local | 4.134 [4.103–4.237] | 0.568 [0.526–0.682] | 4064 → 519 | 176.2 | 7.29× | 86.3% |
| Download | 4.645 [4.566–4.711] | 0.588 [0.587–0.601] | 4582 → 548 | 170.1 | 7.90× | 87.3% |
| Upload | 4.651 [4.529–4.702] | 0.702 [0.701–0.716] | 4509 → 547 | 142.4 | 6.62× | 84.9% |
| Direct | 4.726 [4.702–4.782] | 0.714 [0.691–0.730] | 4601 → 555 | 140.0 | 6.62× | 84.9% |

The Python filesystem reference took 17 [17–20] ms before and 18 [18–18] ms after, rounded. It creates exclusive files and calls `os.fsync` per file. It excludes catalog persistence, directory synchronization, staged publication, in-transfer verification and authorization. It is only a reference for this machine.

## Where the time went

An initial 100 × 1 KiB probe measured 4,974 ms of owner execution in 5,095 ms wall. Directory sync took 1,268 ms, file sync 826 ms and four publication-related commit paths 1,735 ms. Together these occupied **77%** of worker time. Local execution took 4,210 ms. The network alone could not explain the delay.

The following breakdown uses the median-engine sample in each three-run download series. Entries are calls / exclusive milliseconds on C. Nested spans subtract their children on the same thread.

| Operation | Before | After |
| --- | ---: | ---: |
| Directory sync including the root folder | 303 / 1249.5 | 15 / 63.2 |
| File sync | 200 / 804.4 | 100 in the group verification row |
| Concurrent file sync, full reread, hash and thread joins | — | 4 groups / 224.2 |
| Prepare commit | 100 / 409.0 | 4 / 17.8 |
| Checkpoint commit | 100 / 417.3 | combined with intent |
| Intent persistence | 100 / 423.9 | 4 / 17.4 |
| Finish commit including root | 101 / 412.9 | 5 / 19.4 |
| Directory page and job commits | 4 / 17.3 | 4 / 17.8 |
| Frame reads including terminators | 200 / 458.3 | 104 / 51.7 |
| Source inspection | 203 / 115.3 | 203 / 66.1 |
| Destination parent validation | 304 / 91.7 | 112 / 24.9 |
| Stage creation and writes | 100 + 100 / 22.5 | 100 + 100 / 8.8 |
| Exclusive rename | 101 / 17.5 | 101 / 9.1 |
| Owner authorization | 706 / 12.0 | 422 / 4.3 |
| Control checks excluding nested authorization | 606 / 6.1 | 422 / 1.9 |
| Writer lock acquisition | 305 / 2.3 | 17 / 0.1 |
| Session opens including authentication | 2 / 14.6 | 1 / 3.2 |
| Queue lookup | 104 / 4.7 | 8 / 0.3 |

The four main publisher paths fell from 401 to 13 durable commits including the root finish. Additional job, page and root preparation writes still exist. The intent span includes its SQL statement on the original path. Timings include SQLite's synchronization within commits. They do not count individual kernel flushes or isolate lock waits internal to SQLite. Per-item trigger updates remain transactional. The worker polls control state and emits no per-buffer progress log. The aggregate job row serves CLI status requests.

On B, mean transfer request count went from 305 to 209, comprising 205 metadata/page requests and four grouped data requests after optimization. B's traffic commits fell from 100 / 433.1 ms to 4 / 17.7 ms. Reopening sources remained deliberate at 407 opens, averaging 106.1 then 75.1 ms total. Enumeration took under 1 ms here. The 100 source reads and hashes together took under 1 ms. Grant queries fell from 812 to 612. These provider intervals overlap C's waits and **must not be added** to the owner's wall time. Likewise the group row charges elapsed coordinator time once, without adding worker CPU.

A job already reused its authenticated connection. One submission starts the job and short CLI processes poll it. There is no CLI or handshake per file. No cross-job TLS cache, request pipeline or transport replacement was justified. The client rotates by request count, age and idle time. Retaining single-request backpressure and per-member inspection avoids trusting stale directory metadata. The duration of the remaining CLI, scheduling and polling overhead depends on the 100 ms idle worker tick and the polling interval. It is not a direct measure of launch time.

## Small-file decisions

- Group fresh siblings only. Limit work to 32 entries, 64 KiB per member and the lesser of 1 MiB and one requested checkpoint. Keep the 64-entry page limit, ordered access, rate-limited scalar path and existing queue quotas. No archive, second full copy or unbounded prefetch.
- Negotiate `small_files` with the source. Send lengths, versions and individual file frames, then an ordered digest list. Empty entries have digests without data frames. Old providers stay on the original path. Overlong control messages fall back to ordinary ranges. Check the live peer and controller, source version, destination grants, stage and parent identity. Preserve each member's no-replace decision.
- Use cached statements, one preparation commit, one verified publication-intent commit and one result commit per group. Set timestamps before syncing each stage. Its sole range is the whole file, so a complete readback verifies both. Sync both directories before reporting success. Keep WAL and FULL synchronization. [Recovery rules](TRANSFERS.md#small-siblings-and-replay) cover an interrupted group, independent failure reporting and partial visibility.
- Split a budget of eight scoped sync workers across configured lanes. They handle independent files without sharing SQLite handles. Control changes fence progress and publication. Helpers may finish an ongoing sync first. No change to ownership, scheduling quotas or the single active job per destination share.

### Verification width

Three 100 × 1 KiB downloads per width with descriptor sampling, one lane. CPU is the median sampled share of one core for C. RSS and descriptor columns are observed maxima. Concurrent sync wall time includes scheduling, disk contention and waiting. No physical queue depth was measured.

| Width | Engine ms | Wall ms [range] | Files/s | CPU % | RSS MiB | FDs |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 738 | 774 [753–809] | 129 | 10.6 | 13.05 | 50 |
| 2 | 728 | 833 [749–867] | 120 | 10.7 | 12.84 | 50 |
| 4 | 612 | 739 [696–763] | 135 | 11.5 | 13.23 | 50 |
| 8 | 528 | 620 [595–673] | 161 | 13.4 | 13.11 | 50 |
| 16 | 499 | 610 [598–648] | 164 | 16.7 | 13.56 | 50 |

Sixteen gained only about 2% end-to-end over eight with higher CPU and RSS. The normal budget stays at eight. Each lane holds at most 32 member stage handles plus bounded working handles. Sampling cannot establish the absolute descriptor peak.

### Other generated downloads

Three runs each at the 4 MiB default. Flat folders unless labeled. The mixed tree cycles through empty, 1, 4, 16, 64 and 256 KiB files in groups of 25. The nested tree has directories of ten files beneath another directory. The 256 KiB and 1 MiB cases exceed group eligibility.

| File size or shape | Count | Wall ms [range] | Files/s | MiB/s |
| --- | ---: | ---: | ---: | ---: |
| Empty | 100 | 477 [457–598] | 209.8 | 0 |
| 1 KiB | 100 | 588 [587–601] | 170.1 | 0.17 |
| 4 KiB | 100 | 659 [602–767] | 151.8 | 0.59 |
| 16 KiB | 100 | 598 [577–600] | 167.3 | 2.61 |
| 64 KiB | 100 | 706 [686–712] | 141.7 | 8.86 |
| 256 KiB | 20 | 941 [914–987] | 21.2 | 5.31 |
| 1 MiB | 20 | 1091 [986–1092] | 18.3 | 18.34 |
| Mixed | 100 | 1779 [1777–1933] | 56.2 | 3.01 |
| Nested 1 KiB | 100 | 1234 [1217–1247] | 81.0 | 0.08 |

The 100 files/s goal was met for the flat small-file samples. The 250 and 500 targets remain open. Synchronized per-file verification, parent and source rechecks, extra directory work, repeated prefix enumeration and serial persistence for larger siblings still cost time.

## Large files

One 64 MiB file, three repetitions per path. Each result includes startup, submission or invocation and polling where applicable. Throughput uses the median wall time. The first two rows use legacy foreground commands without resumable job state. The one-shot network command is limited to 64 MiB. Cache state and the worker tick matter at this scale.

| Path | Baseline MiB/s | Phase 3P MiB/s | Phase 3P wall ms [range] | Engine ms before → after |
| --- | ---: | ---: | ---: | ---: |
| Phase 1 verified local copy | 544.69 | 535.13 | 120 [111–142] | — |
| Phase 2 one-shot download | 340.31 | 349.31 | 183 [177–187] | — |
| Local job | 135.21 | 140.09 | 457 [381–472] | 368 → 353 |
| Download job | 117.79 | 109.54 | 584 [565–610] | 450 → 469 |
| Upload job | — | 118.31 | 541 [527–591] | — → 468 |
| Direct job | — | 106.37 | 602 [596–613] | — → 485 |

The initial local comparison saved 3.5% of wall time. The initial download took 7.5% longer. To check that apparent regression, four fresh labs alternated old, new, new, old with three repetitions each. The six old downloads had a median of 580.4 ms [559–594], 110.27 MiB/s, 462.3 ms engine. The six new downloads had a median of 574.1 ms [554–608], 111.48 MiB/s, 458.6 ms engine. The 1.1% time saving is small relative to variability. **No reliable default large-download speedup is established.** The unchanged commands provide useful controls. Historical 64 MiB upload and direct observations were 112–124 and 105–116 MiB/s.

For the 353.4 ms local median-engine sample, 16 file syncs took 75.4 ms and 16 checkpoint commits 69.3 ms. Hashes of source, arriving prefix and two readback passes took 36.1, 36.2 and 71.5 ms. Reads took 4.7 ms at source and 9.1 ms on readback. Stage writes took 6.6 ms. Three directory syncs took 12.5 ms. Prepare, intent and finish commits took 13.4 ms. Source opens and parent validation took 3.7 and 3.8 ms. The complete final readback remains independent of range validation. The profile combines both verification passes.

For the 468.7 ms download sample, the owner spent 128.1 ms in 1,040 frame reads including terminators, 89.9 ms in file sync, 69.4 ms committing progress, 73.4 ms hashing readback, 37.8 ms hashing the prefix and 7.4 ms writing stages. The provider averaged 1,024 data frame writes in 48.9 ms and 16 traffic commits in 68.8 ms. These overlap the receiver. For comparison, the original local job used 1,024 stage writes, 2,048 verification reads and 17 file syncs. Phase 3P uses 256 writes, 512 verification reads and 16 syncs. The last sync includes file timestamps.

### I/O width

One 64 MiB file, 4 MiB checkpoints, three samples per width. The remote receiver reads directly into reusable slices and coalesces writes. The source still checks each 64 KiB frame. The network protocol, digests and verification frequency stayed constant.

| KiB | Local engine ms | Download engine ms | Local / download wall MiB/s | Download C peak MiB |
| ---: | ---: | ---: | ---: | ---: |
| 64 | 378 | 483 | 137.9 / 108.6 | 12.72 |
| 128 | 368 | 469 | 132.3 / 111.8 | 13.00 |
| 256 | 360 | 460 | 136.4 / 112.1 | 12.97 |
| 512 | 360 | 456 | 135.3 / 120.0 | 13.34 |
| 1024 | 352 | 456 | 139.0 / 111.3 | 14.58 |

Choose 256 KiB. It captures most of the observed engine-time reduction with two ordinary owner streaming buffers of roughly 512 KiB combined. The provider uses one bounded source buffer per active range. Single-job byte ordering, socket backpressure and verification stay simple. A second pipeline, unbounded read-ahead and platform-specific I/O were not justified by the small read and write costs.

### Transport check

The separate latency lab ran 25 samples per operation. Median fresh CLI launch was 4.31 ms, fresh authenticated ping 31.50 ms and fresh TLS client configuration including key 23.91 ms. In-process TCP connection took 0.163 ms, handshake 5.20 ms and connection through the Orbit greeting 6.34 ms. Persistent ping took 0.114 ms and stat 0.333 ms. Server-local metadata lookup took 0.163 ms and small JSON encode plus decode 0.001 ms. These measures overlap and describe different process lifetimes. The current session budget prevents repeated setup per file.

## Checkpoints and replay

A 128 MiB download, three repetitions per explicit interval. Persistence columns are median total exclusive milliseconds per job for file sync and checkpoint commit. The last two columns come from **separate** single-crash trials. Each pair gives the result before / after the second durable commit. Restart latency includes starting the owner, rehashing, reconnecting and observing a later durable offset with the CLI.

| Interval MiB | Wall ms [range] | MiB/s | Sync / commit ms | Replayed MiB | Restart to progress ms | Restart to finish ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2320 [2292–2350] | 55.16 | 535 / 558 | 1 / 0 | 79 / 78 | 195 / 106 |
| 4 | 1023 [1000–1033] | 125.14 | 162 / 139 | 4 / 0 | 88 / 79 | 204 / 107 |
| 8 | 806 [803–875] | 158.79 | 117 / 75 | 8 / 0 | 101 / 86 | 220 / 204 |
| 16 | 639 [630–677] | 200.21 | 59 / 33 | 16 / 0 | 119 / 96 | 235 / 214 |
| 32 | 597 [513–604] | 214.58 | 24 / 16 | 32 / 0 | 162 / 112 | 278 / 228 |
| 64 | 571 [489–607] | 224.33 | 12 / 10 | 64 / 0 | 264 / 155 | 386 / 273 |

Local 128 MiB medians at 4, 16 and 64 MiB were 159.09, 217.98 and 258.87 MiB/s. Both aspirational throughput targets were reached with larger explicit intervals. At 64 MiB the local and remote rates were 1.63× and 1.79× their respective 4 MiB rates. Each job retained the same final publication checks.

**Why the historical 8 MiB replay occurred.** The earlier `interrupted()` benchmark explicitly submitted `--checkpoint-kib 8192`. Its kill trigger waited for at least 30 MiB of staged data. The historical record shows 24 MiB committed and 8 MiB of excess sender traffic. This accounts for the next 24–32 MiB range being sent without a committed offset. The old counter measures framed payload sent. It cannot distinguish how many bytes waited in the socket from bytes already written to the private stage. It supplies no evidence of replaying two committed 4 MiB ranges. A local prefix rehash sends no payload.

The new lab records completed sender offsets and counts, durable receiver progress, attempts and independent SHA-256 values. The generated file is twice the interval plus 123,457 bytes, with distinct aligned blocks. The first kill lands after sync and readback but before commit. The second lands just after commit. In every trial the provider had sent exactly two intervals. The first resumed request began at the saved offset. Excess sender bytes equaled sent-before-kill minus saved bytes. Every file completed on attempt two. The default case omits the override and confirms 4 MiB.

A valid, unchanged prefix limits loss to one outstanding interval per active job per interruption. Each interval contains one to four sequential wire ranges of at most 16 MiB. A rate limit also caps the interval at a second of payload. A small-file group bounds its outstanding work separately at 1 MiB or less. Multiple failures can accumulate replay. Corruption or loss of a private stage can invalidate much more. A missing post-intent stage requires reconciliation. The byte cap gives no wall-time guarantee on stalled storage. The results support explicit opt-in tuning. No automatic time or bandwidth policy was adopted because one cache-warm loopback system gives little evidence about unstable links or removable media.

## Resource use

Sampled RSS and CPU for the three persistent nodes. CPU is a percentage of one core. The idle observation lasted three seconds. The two tiny-file comparisons used two configured lanes. Short-lived CLI processes and Python are excluded.

| Sample | A / B / C RSS MiB | A / B / C CPU % |
| --- | ---: | ---: |
| Idle | 12.4 / 12.2 / 10.6 | 0.66 / 0.66 / 0.33 |
| 1,000 tiny files, baseline | 12.0 / 12.6 / 12.8 | 0.2 / 3.6 / 5.6 |
| 1,000 tiny files, optimized | 12.2 / 13.3 / 14.2 | 0.2 / 16.2 / 13.7 |
| 10,000 tiny files, historical | 10.9 / 12.0 / 13.9 | 0.2 / 3.6 / 5.7 |
| 10,000 tiny files, optimized | 10.0 / 12.3 / 15.4 | 0.2 / 17.2 / 13.8 |

Higher active utilization bought shorter elapsed time. For example, multiplying the observed CPU fraction by wall time estimates about 0.82 receiver CPU-seconds for 1,000 files versus 2.56 before. On the 100 × 1 KiB download median C CPU rose from 6.3% to 15.3% and peak RSS from 12.61 to 13.56 MiB. On the default 64 MiB local / download jobs C used 39.4% / 31.2% and 11.98 / 12.98 MiB.

A separate 1,000 × 1 KiB download with one lane, profiling and descriptor sampling took 4.878 s [4.871–4.913] or 205.0 files/s over three repetitions. C reached 53 sampled descriptors, 14.56 MiB RSS and median 16.8% CPU. This fixture and worker configuration differ from the historical tiny-file runs.

The regular 64 MiB and 128 MiB transfers reached one full private stage. Rename consumes the stage without a second copy. Observed staging high water for the 100 × 1 KiB run rose from 1 KiB to 32 KiB. The 64 KiB siblings reached 1 MiB. For 10,000 tiny files the sampled peak was 5,120 bytes and C catalog plus sidecars grew by about 6.0 MiB. Catalog growth depends on WAL reuse. Failed, cancelled and orphaned stages can accumulate. The in-flight caps do not bound retained disk usage.

## Method and validation

The original `phase-3` tag remains at `d543f72`. The baseline gate ran before behavior changes. `dc8ff7d` added measurement only. Use it for the repeated profiled comparisons. `9a966c2` added grouping, `f3f3ac0` introduced streaming reuse and `dfae4b3` added segmented checkpoints. `155c337` extended the validation lab. The main post-change matrix used the Phase 3P.4 release. The final gate, mixed-version test, idle sample, 1,000 × 1 KiB run and alternating comparison used the regression candidate.

All fixtures were generated under disposable homes. Free space was checked before large transfers and stayed above 90 GiB at the capacity checks. Suites were run separately. Live payload in the comparison script is capped at 3 GiB for source plus result. The benchmark writes ordinary files, with a repeating random block for large files. No cache flush or cold-drive assumption was made. The checkpoint lab additionally marks each aligned block with its offset. Timings exclude fixture creation, pairing, route setup and independent name and SHA-256 comparison. The historical fixture polls every 200 ms for directories. The comparison tool polls every 50 ms for directories and 10 ms for files, plus CLI overhead. `ps` samples process CPU and RSS around every 50 ms. Stage size is sampled every 5 ms until first data and every 25 ms afterward. Short peaks may be missed. The sampling and profiling themselves have a cost.

| Gate | Result on the final candidate |
| --- | --- |
| `./scripts/check.sh` | Format, strict all-target Clippy, 52 default Rust tests and locked release build passed. |
| Ignored Rust tests | All five passed. The 57 total includes borrowed-frame bounds and truncation, queue saturation and idempotent retry, group size limits, damaged or missing stages and existing recovery cases. |
| `three_nodes.py --extended` | Passed. A's observer and node died at a nonzero checkpoint. B and C completed 8 MiB with zero controller payload. Duplicate requests, endpoint restarts, permission changes, scope denials and revocation passed. |
| `recovery.py` | Seven cases passed, including concurrent jobs across shares, competing names in one directory with one winner, paused restart, cancellation, unavailable storage and changed sources. Same-share jobs serialize at claim. Synthetic capacity exhaustion is covered by Rust. |
| `batch_recovery.py` | Passed with unique contents for 70 siblings. Killed the owner after preparation, after intent, after one rename and after both directory syncs. Recovered every manifest. A late target survived unchanged. Concurrent verification pause and cancellation, changed source, write downgrade, read revocation, revocation of A after the first frame, legacy Phase 3 provider fallback and source preservation passed. Descriptor growth was checked during preparation where `lsof` was available. |
| `checkpoint_recovery.py` | All 12 owner kills recovered with correct saved offsets, ordered bounded requests, attempt counts, sender traffic and source and destination digests. |
| Release benchmark suite | All measured workloads passed independent content checks. No residual transfer nodes were found after shutdown. |

### Reproduce

Run from the repository root. Use the [test guide](TESTING.md#phase-3p) for the complete gate. Commands below are independent experiments. Start with the short comparison before running larger sweeps.

```sh
source scripts/env.sh
./scripts/check.sh
cargo test --workspace --locked -- --ignored
python3 -B scripts/three_nodes.py --extended
python3 -B scripts/recovery.py
python3 -B scripts/batch_recovery.py
python3 -B scripts/checkpoint_recovery.py
cargo build --release --locked -p orbit-core --example latency
python3 -B scripts/latency.py

python3 -B scripts/perf_suite.py --count 100 --mode download --repeat 3
python3 -B scripts/perf_suite.py --count 1000 --idle --fds
python3 -B scripts/bench_transfers.py --tiny-count 100 1000 10000
```

For an isolated baseline build, keep the current checkout and build the archived commit in a fresh directory. The first archive supports job profiles. The second is the unmodified Phase 3 provider. Keep the temporary build until the comparisons have finished.

```sh
bench_root="$(mktemp -d)"
for rev in dc8ff7d phase-3; do
  mkdir "$bench_root/$rev"
  git archive "$rev" | tar -x -C "$bench_root/$rev"
  cargo build --locked --release --manifest-path "$bench_root/$rev/Cargo.toml"
done
baseline="$bench_root/dc8ff7d/target/release/orbit"
legacy="$bench_root/phase-3/target/release/orbit"
python3 -B scripts/batch_recovery.py --phase3-binary "$legacy"
for binary in "$baseline" target/release/orbit; do
  for mode in native local download upload direct; do
    python3 -B scripts/perf_suite.py --binary "$binary" --mode "$mode" --count 100
  done
  for mode in copy oneshot local download; do
    python3 -B scripts/perf_suite.py --binary "$binary" --mode "$mode" --count 1 --size-kib 65536
  done
done
```

The remaining sweeps use the optimized release. Each comparison defaults to three iterations. The verification width override is restricted to the disposable store. For the alternating download check use `--binary` with the baseline, candidate, candidate and baseline in sequence.

```sh
for width in 1 2 4 8 16; do
  ORBIT_BENCH_SYNC_WORKERS=$width python3 -B scripts/perf_suite.py --count 100 --fds
done
for size in 0 1 4 16 64; do
  python3 -B scripts/perf_suite.py --count 100 --size-kib "$size"
done
for size in 256 1024; do
  python3 -B scripts/perf_suite.py --count 20 --size-kib "$size"
done
for shape in mixed nested; do
  python3 -B scripts/perf_suite.py --count 100 --shape "$shape"
done
for mode in local download; do
  for width in 64 128 256 512 1024; do
    python3 -B scripts/perf_suite.py --mode "$mode" --count 1 --size-kib 65536 --buffer-kib "$width"
  done
done
for interval in 1024 4096 8192 16384 32768 65536; do
  python3 -B scripts/perf_suite.py --mode download --count 1 --size-kib 131072 --checkpoint-kib "$interval"
done
for interval in 4096 16384 65536; do
  python3 -B scripts/perf_suite.py --mode local --count 1 --size-kib 131072 --checkpoint-kib "$interval"
done
for mode in upload direct; do
  python3 -B scripts/perf_suite.py --mode "$mode" --count 1 --size-kib 65536
done
```

## Phase 3C validation priorities

1. Build and run the generated gate on Linux first. Exercise local filesystem no-replace and directory sync semantics, reduced descriptor limits, concurrent writers, case aliases, restart and mixed-version sessions. Recheck the optimal sync width under different storage latencies.
2. Implement and verify Windows handle-relative containment, reparse-point rejection, file identity, reserved names, case collisions, sharing modes and exclusive publication on NTFS. The Unix implementation currently keeps staging handles open across rename. Validate native close, flush and rename ordering before exposing that path.
3. Test filesystem-specific timestamp precision, identity, locking and crash behavior on approved disposable images. Treat exFAT and network filesystems separately. Fail closed where the filesystem cannot provide the required publication guarantees. Stage on the destination filesystem. Reassess byte and time limits using slower and interrupted links.
4. Keep physical-device, power-loss, Keychain, real LAN and removable-media tests separately scoped. A process kill and an OS-cache reread cannot establish hardware persistence. This phase involved no personal datasets or external drives. No UI, internet transport, service installation or deployment was added. Phase 3D remains the [design gate](DESIGN-BRIEF.md).
