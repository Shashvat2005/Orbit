#!/usr/bin/env python3
"""Measure replay across committed boundaries using disposable B and C nodes."""
import argparse
import json
from pathlib import Path
from queue import Queue
import select
import shutil
import threading
import time
import uuid

from bench_transfers import BINARY, MIB, digest, fixture
from three_nodes import Lab


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def collect_ranges(proc, records):
    for line in proc.stderr:
        if line.startswith("ORBIT_RANGE "):
            _, offset, count = line.split()
            records.put((int(offset), int(count)))


def check_ranges(records, start, end, interval):
    cursor = start
    while cursor < end:
        offset, n = records.get(timeout=3)
        require(offset == cursor, f"unexpected offset {offset}, expected {cursor}")
        require(0 < n <= 16 * MIB, "invalid wire range")
        require(n <= interval - (cursor % interval), "range crossed logical checkpoint")
        cursor += n
    require(cursor == end, "unexpected final offset")


def exercise(lab, shares, records, mib, when):
    interval = mib * MIB
    size = 2 * interval + 123457
    src = lab.files("b", "b") / f"source-{mib}-{when}"
    dest = lab.files("c", "c") / src.name
    fixture(src, size)
    # Distinguish aligned ranges even when the throughput fixture repeats.
    with src.open("r+b") as file:
        for offset in range(0, size, MIB):
            file.seek(offset)
            file.write(offset.to_bytes(8, "big"))
    expected = digest(src)
    lab.stop("c")
    lab.env["ORBIT_TEST_CHECKPOINT_HOLD"] = when
    proc = lab.start("c")
    lab.env.pop("ORBIT_TEST_CHECKPOINT_HOLD")
    job = str(uuid.uuid4())

    def sent():
        return lab.run("b", "transfers", "traffic")["sent"]

    def checkpoint():
        return lab.run("c", "transfers", "inspect", job)["checkpointed"]

    before = sent()
    args = ["transfers", "submit", shares["b"], src.name, shares["c"], dest.name,
            "--source", lab.fp["b"], "--id", job]
    if mib != 4:  # Exercise the real CLI default as well as explicit overrides.
        args += ["--checkpoint-kib", str(mib * 1024)]
    lab.run("c", *args)
    ready, _, _ = select.select([proc.stderr], [], [], 25)
    require(ready and proc.stderr.readline().strip() == f"ORBIT_CHECKPOINT {when}",
            "missing checkpoint marker")
    lab.stop("c", kill=True)
    saved = checkpoint()
    delivered = sent() - before
    require(saved == (interval if when == "before" else 2 * interval), "wrong durable offset")
    require(delivered == 2 * interval, "unexpected sender total before restart")
    check_ranges(records, 0, delivered, interval)
    require(not dest.exists(), "published a partial destination")

    start = time.monotonic()
    lab.start("c")
    while checkpoint() <= saved:
        if time.monotonic() - start > 30:
            raise TimeoutError("restart did not advance the checkpoint")
        time.sleep(.005)
    first = time.monotonic() - start
    done = lab.wait("c", job, "completed", timeout=30)
    elapsed = time.monotonic() - start
    replay = sent() - before - size
    check_ranges(records, saved, size, interval)
    require(records.empty() and replay == delivered - saved, "extra range or replay mismatch")
    require(done["attempts"] == 2 and done["verified"] == size, "incomplete recovery")
    require(digest(dest) == digest(src) == expected, "source or destination digest mismatch")
    print(json.dumps(dict(interval_mib=mib, kill=when, durable_bytes=saved,
                          sent_before_kill=delivered, replay_bytes=replay,
                          first_resumed_offset=saved, restart_to_progress_s=first,
                          restart_to_completion_s=elapsed, verified=size)), flush=True)
    src.unlink()
    dest.unlink()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=BINARY)
    args = parser.parse_args()
    with Lab(args.binary) as lab:
        if shutil.disk_usage(lab.home).free < 512 * MIB:
            raise SystemExit("insufficient space for generated recovery cases")
        for p in "bc":
            lab.init(p)
        lab.env["ORBIT_TEST_RANGE_TRACE"] = "1"
        lab.start("b")
        lab.env.pop("ORBIT_TEST_RANGE_TRACE")
        records = Queue()
        reader = threading.Thread(target=collect_ranges, args=(lab.nodes["b"], records), daemon=True)
        reader.start()
        lab.pair("b", "c")
        shares = {p: lab.share(p, p) for p in "bc"}
        lab.run("b", "shares", "grant", shares["b"], lab.fp["c"])
        lab.route("c", "b", "b")
        for interval in (1, 4, 8, 16, 32, 64):
            for when in ("before", "after"):
                exercise(lab, shares, records, interval, when)
        lab.stop("b")
        reader.join(timeout=2)


if __name__ == "__main__":
    main()
