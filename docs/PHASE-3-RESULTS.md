# Phase 3 evidence · 2027-01-01

Apple M2 Pro, 16 GiB, macOS 27.0.1, workspace Rust 1.101.0. All copies used generated storage on one Mac. Every network test used disposable credentials and loopback. [Reproduction commands](TESTING.md) · [Operations and durability](TRANSFERS.md)

## Reliability gate

Format, strict all-target Clippy, workspace tests and release build passed. **54 Rust tests** passed across the default and explicitly enabled groups, up from 40. Both prior catalog generations were exercised. The independent release labs ran twice on the final candidate. No source removal command exists.

| Requested scenarios | Exercise and observed outcome |
| --- | --- |
| 1, 2, 24, 34, 35 | `recovery.py` paused and resumed a live file, restarted while paused and cancelled another. Generated sources and an unrelated staging sentinel stayed intact. The successful rename consumed only its own stage. |
| 3, 4, 6–8 | `three_nodes.py --extended` killed the real source and destination separately and together. The source kill broke the connection. A route refresh and bounded retries restored it. Destination restart recovered a verified prefix. |
| 5, 32, 33 | A observed 262,144 durable bytes before its observer CLI and node were killed. B and C finished the 8,388,608-byte copy. After A restarted, status and destination bytes matched. B sent and C received exactly 8,388,608 file bytes. A sent and received zero. Unrelated writers could neither list nor manage A's jobs. |
| 9–11 | A generated slot moved outside the slot registry. A different registered volume at the old name received no output. Restoring the original resumed the job. This simulated detachment without manipulating hardware. |
| 12 | A synthetic competing reservation exhausted available capacity in the admission check. Publication waited and resumed once released. No real disk was filled. |
| 13–14 | Modify-in-place and replace-while-paused cases both refused publication. |
| 15–18 | Generated stages were shortened, corrupted, lost, extended or left without a prefix digest. Safe restart or truncation produced matching bytes. Missing source or parent identity caused a failure. |
| 19–21 | Rust fixtures constructed the on-disk states immediately before and after rename. A changed target and a late collision were preserved. The network lab discarded responses and replayed the same job before and after completion. Only one result was published. |
| 22–23 | Live peer revocation and a separate destination write downgrade left unpublished jobs waiting for authorization. Missing grants on either source relationship, read-only destination, traversal and remote route changes were denied. |
| 25, 31 | Two worker slots ran jobs concurrently across destination shares. Same-share jobs targeting one name produced exactly one winner. A separate test created a competing target immediately before the exclusive rename. |
| 26–30 | Empty files and folders, an 18-level tree, duplicate Unicode basenames, hidden files, mixed sizes and links were exercised. A partial retry kept the inode of an already completed sibling. Directory mutation across pages was detected. |

Additional tests checked permission handling, reserved names, retry exhaustion, conflict policies, a sparse four-byte tail above 4 GiB and oversized or overflowing range requests. The sparse fixture only tested offsets. Process termination used actual child kills. The rename and space failures were controlled simulations. There was no OS reboot, power cut, physical removal, WAN, multicast or Keychain test.

## Copy measurements

The main release run started with 98.4 GiB free. Timings include queue acceptance, worker scheduling, verification, synchronization and polling. The source files were physically written with repeated random 1 MiB blocks. The page cache was uncontrolled. A separate SHA-256 or byte comparison checked each result outside the timed interval. Each cell below represents one observation. Very short samples are especially sensitive to scheduling. These figures describe a local experiment.

| File | Local MiB/s | Download MiB/s | First observed download stage bytes | C peak RSS on download |
| --- | ---: | ---: | ---: | ---: |
| 1 MiB | 11.64 | 9.27 | 60 ms | 12.9 MiB |
| 16 MiB | 75.25 | 69.22 | 97 ms | 13.1 MiB |
| 64 MiB | 158.25 | 114.31 | 120 ms | 13.2 MiB |
| 256 MiB | 173.95 | 144.30 | 115 ms | 13.3 MiB |
| 1 GiB | 183.92 | 147.61 | 119 ms | 11.4 MiB |

At 64 MiB, an A-to-C upload reached **112.18 MiB/s** and the A-controlled B-to-C transfer reached **104.60 MiB/s**. The Phase 2 one-shot 64 MiB median was 329.04 MiB/s. Durable jobs cost substantially more here. They include queue delay, synchronized checkpoints, grant checks, range readback and whole-file verification. The timings cannot allocate the difference precisely among those costs.

A second run after the recovery hardening also passed the independent content checks. Local and download throughput at 1 GiB reached 187.80 and 157.10 MiB/s respectively. At 64 MiB the upload reached 124.36 MiB/s and the direct transfer reached 115.82 MiB/s. The second 1,000-file run took 44.68 s. The variation between runs makes individual measurements unsuitable as service guarantees.

### Checkpoint and scheduling costs

| Checkpoint | 256 KiB | 1 MiB | 4 MiB | 8 MiB | 16 MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 64 MiB download, MiB/s | 16.59 | 54.62 | 133.25 | 159.66 | 197.88 |

Network frames remained 64 KiB. Larger checkpoints reduced the number of synchronized updates and round trips. The default 4 MiB trades some throughput for a shorter replay window. In a separate 128 MiB pull using 8 MiB checkpoints, a real receiver kill left 24 MiB committed. The first new checkpoint appeared 116 ms after relaunch began. Completion took 713 ms after relaunch, with 8 MiB of excess sender traffic. Two 64 MiB pulls from different peers into separate shares reached 112.14 MiB/s aggregate with one worker and 144.77 MiB/s with two.

### Directories, capacity and memory

- Fifty tiny remote files took 6.69 s with the original rollback journal and 2.90 s after enabling WAL with FULL synchronization. After grouping preparation writes, 1,000 remote files took 44.84 s (22.3 files/s). A separate 10,000-file run finished in 487.83 s of monotonic time (20.5 files/s). All 10,000 contents and names matched. Machine wall time advanced unevenly during this longer run. The rate is indicative. A four-branch mixed tree took 0.66 s. Per-file commits and directory rescans remain substantial costs.
- A 1 GiB job used up to one full 1 GiB private stage before rename. C's catalog and sidecars grew by 1.86 MiB during the local 1 GiB sample and reused allocated space on the next download. C's catalog grew by 4.06 MiB in the 1,000-file sample and 9.66 MiB in the independent 10,000-file run. WAL high-water marks affect these numbers.
- CPU below is approximate percent of one core per node, based on process CPU time deltas. RSS sampled with `ps` about every 50 ms plus command overhead can miss short peaks. Totals sum the three resident nodes, excluding the benchmark driver and short-lived CLI processes. Stage observation polls every 5 ms until data appears, then every 25 ms. This bounds first observed storage activity, separate from wire latency.

| Sample | A / B / C peak RSS, MiB | Combined sampled peak, MiB | A / B / C CPU % |
| --- | ---: | ---: | ---: |
| Idle over 3 s | 12.4 / 12.2 / 11.3 | 35.9 | 0.33 / 0.66 / 0.66 |
| 1 GiB local | 10.4 / 11.2 / 11.7 | 33.4 | 0.2 / 0.2 / 54.6 |
| 1 GiB download | 9.8 / 11.4 / 11.4 | 32.5 | 0.3 / 25.7 / 44.2 |
| 64 MiB upload | 11.1 / 10.8 / 11.9 | 33.9 | 19.3 / 0 / 33.3 |
| 64 MiB direct | 11.2 / 11.4 / 12.1 | 34.7 | 0 / 21.2 / 34.3 |
| 10,000 files | 10.9 / 12.0 / 13.9 | 35.7 | 0.2 / 3.6 / 5.7 |

RSS did not scale with individual file size in this range. The design keeps fixed buffers and a single in-flight range. Larger-than-RAM physical files, hundreds of gigabytes and hundreds of thousands of entries remain untested.

## Connection latency

Each row uses 25 monotonic samples in disposable profiles. The timing hooks print only durations when explicitly enabled in the test credential mode. A fresh CLI ping includes startup and shutdown. Warm setup uses a single process with separate connections. Component samples overlap and their medians should not be summed. Server write time covers encoding through TLS flush. It excludes client receipt and parsing.

| Operation | Median ms | p95 ms |
| --- | ---: | ---: |
| CLI process with `--version` | 4.847 | 8.209 |
| Profile and database open, warm | 0.298 | 0.328 |
| Signing key load and validation, fresh process | 0.199 | 0.219 |
| TLS client configuration including key, fresh process | 23.739 | 24.488 |
| TCP connect, warm process | 0.132 | 0.171 |
| TLS handshake, warm process | 6.662 | 6.871 |
| Warm connection including TLS and Orbit hello | 7.610 | 7.800 |
| Small JSON encode and decode | 0.001 | 0.001 |
| Server ping authorization and dispatch | 0.007 | 0.010 |
| Server ping response write | 0.011 | 0.013 |
| Server-profile local metadata lookup | 0.164 | 0.186 |
| Fresh CLI authenticated ping | 36.642 | 43.611 |
| Persistent authenticated ping | 0.097 | 0.118 |
| Persistent authenticated stat | 0.294 | 0.364 |

Fresh client configuration dominated the observed 37 ms path. The measurement includes provider, client configuration and connection initialization. It does not isolate individual library internals. Range pulls reuse sessions and rotate before the request count, age or idle deadline. Pairing and grant checks still run during reuse.
