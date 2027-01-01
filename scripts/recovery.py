#!/usr/bin/env python3
"""Opt-in loopback recovery checks using disposable test-store profiles only."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import time
import uuid

from three_nodes import Lab


SIZE = 4 * 1024 * 1024
RATE = 2 * 1024 * 1024
CHECKPOINT = 256


def payload(seed: int, size: int = SIZE) -> bytes:
    return bytes((i * 37 + seed * 19) % 251 for i in range(size))


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def submit_local(lab, share_from, path_from, share_to, path_to, *, jobid=None):
    jobid = jobid or str(uuid.uuid4())
    lab.run("c", "transfers", "submit", share_from, path_from, share_to, path_to,
            "--id", jobid, "--rate", RATE, "--checkpoint-kib", CHECKPOINT)
    return jobid


def progress(lab, jobid, timeout=12):
    end = time.monotonic() + timeout
    latest = None
    while time.monotonic() < end:
        latest = lab.run("c", "transfers", "inspect", jobid)
        if latest.get("checkpointed", 0) >= CHECKPOINT * 1024:
            return latest
        if latest.get("state") in {"failed", "conflict", "cancelled"}:
            raise AssertionError(f"{jobid} stopped before checkpoint: {latest}")
        time.sleep(0.05)
    raise TimeoutError(f"{jobid} made no checkpoint progress: {latest}")


def control_wait(lab, jobid, action, terminal, policy=None):
    args = ["transfers", action, jobid]
    if policy:
        args += ["--policy", policy]
    lab.run("c", *args)
    return lab.wait("c", jobid, terminal, timeout=12)


def check_source_and_destination(lab, source, destination, expected):
    require(source.exists(), f"source unexpectedly missing: {source}")
    require(source.read_bytes() == expected, f"source changed unexpectedly: {source}")
    require(destination.exists() and destination.read_bytes() == expected,
            f"verified destination bytes mismatch: {destination}")


def run(binary):
    with Lab(binary) as lab:
        lab.init("c")
        lab.start("c", jobs=2)
        src_id = lab.share("c", "src")
        dst_id = lab.share("c", "dst")
        dst2_id = lab.share("c", "dst2")
        source_dir = lab.files("c", "src")
        dst_dir = lab.files("c", "dst")
        dst2_dir = lab.files("c", "dst2")
        staging = lab.home / ".orbit-dev" / "profiles" / "c" / "staging"

        # Durable pause survives a whole node process restart, then resumes.
        data = payload(1)
        source = source_dir / "restart.bin"
        source.write_bytes(data)
        ident = submit_local(lab, src_id, "restart.bin", dst_id, "restart.out")
        progress(lab, ident)
        control_wait(lab, ident, "pause", "paused")
        lab.stop("c", kill=True)
        lab.start("c", jobs=2)
        require(lab.run("c", "transfers", "inspect", ident).get("state") == "paused",
                "paused state did not survive node restart")
        lab.run("c", "transfers", "resume", ident)
        done = lab.wait("c", ident, "completed", timeout=15)
        check_source_and_destination(lab, source, dst_dir / "restart.out", data)
        require(done.get("verified") == len(data), f"resume verification mismatch: {done}")

        # Cancellation leaves source and unrelated staging files intact.
        data = payload(2)
        source = source_dir / "cancel.bin"
        source.write_bytes(data)
        sentinel = staging / "unrelated-sentinel"
        staging.mkdir(parents=True, exist_ok=True)
        sentinel.write_bytes(b"keep this unrelated file")
        ident = submit_local(lab, src_id, "cancel.bin", dst_id, "cancel.out")
        progress(lab, ident)
        control_wait(lab, ident, "cancel", "cancelled")
        require(not (dst_dir / "cancel.out").exists(),"cancel published a destination")
        require(source.read_bytes() == data, "cancel removed or changed source")
        require(sentinel.read_bytes() == b"keep this unrelated file", "cancel removed unrelated staging sentinel")

        # Two workers preserve independent same-name destinations and no-replace behavior.
        a, b = payload(3), payload(4)
        (source_dir / "same.bin").write_bytes(a)
        (source_dir / "same2.bin").write_bytes(b)
        (dst_dir / "same.out").write_bytes(b"existing destination")
        existing = dst_dir / "same.out"
        # First verify an existing destination is retained, then clear it so
        # the two workers race for the same initially vacant name.
        conflict_id = submit_local(lab, src_id, "same.bin", dst_id, "same.out")
        conflict = lab.wait("c", conflict_id, {"failed", "conflict"}, 12)
        require(existing.read_bytes() == b"existing destination",
                f"pre-existing destination was replaced: {conflict}")
        existing.unlink()
        first = submit_local(lab, src_id, "same.bin", dst_id, "same.out")
        second = submit_local(lab, src_id, "same2.bin", dst_id, "same.out")
        third = submit_local(lab, src_id, "same2.bin", dst2_id, "same.out")
        progress(lab,first)
        progress(lab,third)
        require(all(lab.run("c","transfers","inspect",j)["state"] == "running"
                    for j in (first,third)), "no concurrent running jobs across shares")
        states = {job: lab.wait("c", job, {"failed", "conflict", "completed"}, 15)
                  for job in (first, second, third)}
        competing = [states[first]["state"], states[second]["state"]]
        require(competing.count("completed") == 1 and
                all(state in {"failed", "conflict", "completed"} for state in competing),
                f"same-share path race did not produce one no-replace winner: {states}")
        chosen = (dst_dir / "same.out").read_bytes()
        require(chosen in {a, b}, "same-share destination contains unexpected bytes")
        require(states[third].get("state") == "completed", f"second destination share job failed: {states[third]}")
        require((dst2_dir / "same.out").read_bytes() == b, "parallel destination bytes mismatch")

        # A missing generated volume at the old slot must not be silently substituted.
        data = payload(5)
        source = source_dir / "detach.bin"
        source.write_bytes(data)
        ident = submit_local(lab, src_id, "detach.bin", dst_id, "detach.out")
        progress(lab, ident)
        control_wait(lab, ident, "pause", "paused")
        old_slot = lab.home / ".orbit-dev" / "profiles" / "c" / "slots" / "dst"
        parked = lab.home / "parked-original-volume"
        old_slot.rename(parked)
        replacement = None
        try:
            lab.run("c", "sandbox", "register", "dst", "--sample")
            replacement = old_slot
            lab.run("c", "transfers", "resume", ident)
            lab.wait("c", ident, "waiting_storage", 12)
            require(not (lab.files("c", "dst") / "detach.out").exists(),
                    "transfer wrote into the replacement volume at the old slot")
            replacement.rename(lab.home / "parked-replacement-volume")
            replacement = None
            parked.rename(old_slot)
            parked = None
            state = lab.wait("c", ident, "completed", 15)
            check_source_and_destination(lab, source, lab.files("c", "dst") / "detach.out", data)
            require(state.get("verified") == len(data), f"storage return verification mismatch: {state}")
        finally:
            if replacement is not None and replacement.exists():
                shutil.rmtree(replacement, ignore_errors=True)
            if parked is not None and parked.exists() and not old_slot.exists():
                parked.rename(old_slot)
        require(source.read_bytes() == data, "detached-volume job altered source")

        # Source mutation and replacement while paused both fail safely.
        for name, replace in (("mutate", False), ("replace", True)):
            original = payload(6 if not replace else 7)
            source = source_dir / f"{name}.bin"
            source.write_bytes(original)
            ident = submit_local(lab, src_id, source.name, dst_id, f"{name}.out")
            progress(lab, ident)
            control_wait(lab, ident, "pause", "paused")
            if replace:
                new_source = source_dir / "replacement.tmp"
                new_source.write_bytes(payload(99))
                new_source.replace(source)
            else:
                with source.open("r+b") as file:
                    file.seek(0)
                    file.write(b"changed")
            lab.run("c", "transfers", "resume", ident)
            state = lab.wait("c", ident, {"failed", "conflict"}, 12)
            require(state.get("state") in {"failed", "conflict"}, f"unsafe source change accepted: {state}")
            require(not (dst_dir/f"{name}.out").exists(), "changed source was published")
            require(source.exists(), f"changed source was removed: {source}")

        # Private partial data loss/corruption while paused must fail safely.
        for damage in ("remove", "corrupt"):
            data = payload(8 if damage == "remove" else 9)
            source = source_dir / f"partial-{damage}.bin"
            source.write_bytes(data)
            before = {p.name for p in staging.iterdir()} if staging.exists() else set()
            ident = submit_local(lab, src_id, source.name, dst_id, f"partial-{damage}.out")
            progress(lab, ident)
            control_wait(lab, ident, "pause", "paused")
            candidates = [p for p in staging.iterdir() if p.is_file() and p.name not in before]
            require(candidates, f"could not locate private partial data for job {ident} in {staging}")
            if damage == "remove":
                candidates[0].unlink()
            else:
                candidates[0].write_bytes(b"corrupt partial")
            lab.run("c", "transfers", "resume", ident)
            state = lab.wait("c", ident, "completed", 15)
            check_source_and_destination(lab, source, dst_dir / f"partial-{damage}.out", data)
            require(state.get("verified") == len(data), f"damaged partial restart verification mismatch: {state}")

        print(json.dumps({"recovery": "passed", "cases": 7, "home": "temporary", "network": "loopback-only"}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/orbit"))
    args = parser.parse_args()
    if not args.binary.is_file():
        parser.error(f"binary does not exist: {args.binary}")
    run(args.binary)


if __name__ == "__main__":
    main()
