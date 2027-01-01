#!/usr/bin/env python3
"""Bounded release comparison runs for Orbit transfer paths (JSON Lines)."""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import threading
import time
import uuid

from three_nodes import Lab
from bench_transfers import Sampler, fixture as write_fixture, usage, compare

MIB = 1024 * 1024
LIMIT = 3 * 1024**3
TERMINAL = {"completed", "failed", "partial", "cancelled", "conflict",
            "waiting_network", "waiting_authorization", "waiting_storage"}


def emit(**value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def profile_reader(proc, rows, node):
    def read():
        try:
            for line in proc.stderr:
                if line.startswith(("ORBIT_PROFILE ", "ORBIT_PROVIDER ")):
                    prefix = "ORBIT_PROFILE " if line.startswith("ORBIT_PROFILE ") else "ORBIT_PROVIDER "
                    try:
                        row = json.loads(line[len(prefix):])
                        row["record_type"] = prefix.strip()
                        row["node"] = node
                        rows.append(row)
                    except json.JSONDecodeError:
                        pass
        except (OSError, ValueError):
            pass

    thread = threading.Thread(target=read, daemon=True)
    thread.start()
    return thread


def fixture(root, count, size, shape):
    root.mkdir(parents=True)
    chunk = os.urandom(max(1, min(size or MIB, MIB)))
    for i in range(count):
        if shape == "nested":
            parent = root / f"d{i // 100:04d}" / f"s{i // 10:04d}"
            parent.mkdir(parents=True, exist_ok=True)
        elif shape == "mixed":
            parent = root / f"g{i // 25:04d}"
            parent.mkdir(parents=True, exist_ok=True)
        else:
            parent = root
        path = parent / f"f{i:06d}.bin"
        n = size
        if shape == "mixed":
            n = (0, 1024, 4096, 16384, 65536, 262144)[i % 6]
        with path.open("xb") as out:
            while n:
                part = chunk[:min(len(chunk), n)]
                out.write(part)
                n -= len(part)


def copy_native(source, destination):
    start = time.monotonic()
    if source.is_dir():
        destination.mkdir()
        for item in source.rglob("*"):
            target = destination / item.relative_to(source)
            if item.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            elif item.is_file():
                target.parent.mkdir(parents=True, exist_ok=True)
                with item.open("rb") as src, target.open("xb") as dst:
                    shutil.copyfileobj(src, dst, MIB)
                    dst.flush()
                    os.fsync(dst.fileno())
    else:
        with source.open("rb") as src, destination.open("xb") as dst:
            shutil.copyfileobj(src, dst, MIB)
            dst.flush()
            os.fsync(dst.fileno())
    return time.monotonic() - start


def count_fds(pid):
    try:
        out = subprocess.check_output(["lsof", "-nP", "-a", "-p", str(pid), "-Ff"],
                                      timeout=3, text=True, stderr=subprocess.DEVNULL)
        return sum(line.startswith("f") and line[1:].isdigit() for line in out.splitlines())
    except (subprocess.SubprocessError, OSError):
        return None


def catalog_sizes(lab):
    root = lab.home / ".orbit-dev" / "profiles" / "c"
    result = {}
    for suffix, key in (("", "main"), ("-wal", "wal"), ("-shm", "shm"), ("-journal", "journal")):
        try:
            result[key] = (root / ("catalog.sqlite3" + suffix)).stat().st_size
        except FileNotFoundError:
            result[key] = 0
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/orbit"))
    parser.add_argument("--mode", choices=("local", "download", "direct", "upload", "native", "copy", "oneshot"), default="download")
    parser.add_argument("--count", type=int, default=100)
    parser.add_argument("--size-kib", type=int, default=1)
    parser.add_argument("--shape", choices=("flat", "nested", "mixed"), default="flat")
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--checkpoint-kib", type=int, default=4096)
    parser.add_argument("--buffer-kib", type=int, choices=(64, 128, 256, 512, 1024))
    parser.add_argument("--fds", action="store_true", help="also sample open descriptors on C with lsof")
    parser.add_argument("--idle", action="store_true", help="also sample idle nodes for three seconds")
    args = parser.parse_args()
    if args.count == 1 and args.shape != "flat":
        parser.error("single-file samples require --shape flat")
    if not 1 <= args.count <= 10000 or not 0 <= args.size_kib <= LIMIT // 1024 or args.repeat < 1:
        parser.error("count must be 1..10000, size-kib nonnegative, and repeat positive")
    if args.mode in ("copy", "oneshot") and args.count != 1:
        parser.error("copy and oneshot modes require --count 1")
    if not 256 <= args.checkpoint_kib <= 65536:
        parser.error("checkpoint-kib must be 256..65536")
    binary = args.binary.resolve()
    if not binary.is_file():
        parser.error(f"binary not found: {binary}")
    env_buffer = str(args.buffer_kib) if args.buffer_kib is not None else None
    total = args.count * args.size_kib * 1024
    if args.shape == "mixed":
        sizes = [(0, 1024, 4096, 16384, 65536, 262144)[i % 6] for i in range(args.count)]
        total = sum(sizes)
    if total * 2 > LIMIT:
        parser.error("fixture exceeds 3 GiB live-data limit")

    samples = []
    with Lab(binary) as lab:
        free = shutil.disk_usage(lab.home).free
        if free < total * 2 + 128 * MIB:
            raise SystemExit("insufficient free space for source, destination, and lab overhead")
        lab.env["ORBIT_PROFILE_TIMINGS"] = "1"
        if env_buffer:
            lab.env["ORBIT_BENCH_BUFFER_KIB"] = env_buffer
        for profile in "abc":
            lab.init(profile)
        for x, y in (("a", "b"), ("a", "c"), ("b", "c")):
            lab.pair(x, y)
        shares = {p: lab.share(p, p) for p in "abc"}
        local_share = lab.share("c", "local")
        lab.run("b", "shares", "grant", shares["b"], lab.fp["c"])
        lab.run("b", "shares", "grant", shares["b"], lab.fp["a"])
        lab.run("a", "shares", "grant", shares["a"], lab.fp["c"])
        lab.run("c", "shares", "grant", shares["c"], lab.fp["a"], "--write")
        lab.route("c", "b", "b")
        lab.route("c", "a", "a")
        if args.idle:
            start = time.monotonic()
            before = {p: usage(lab.nodes[p].pid) for p in "abc"}
            time.sleep(3)
            for p in "abc":
                rss, cpu = usage(lab.nodes[p].pid)
                emit(kind="idle", node=p, rss_bytes=rss,
                     cpu_percent_one_core=100 * (cpu - before[p][1]) / (time.monotonic() - start))
        profile_rows, readers = [], {}
        for p in "abc":
            proc = lab.nodes[p]
            readers[p] = profile_reader(proc, profile_rows, p)
        roots = {p: lab.files(p, p) for p in "abc"}
        source_root = roots["b"] if args.mode in ("download", "direct", "oneshot") else lab.files("c", "local")
        if args.mode == "upload":
            source_root = roots["a"]
        for iteration in range(args.repeat):
            src = source_root / f"fixture-{iteration}"
            if args.count == 1:
                write_fixture(src, total)
            else:
                fixture(src, args.count, args.size_kib * 1024, args.shape)
            dest_root = roots["c"]
            dest = dest_root / f"result-{iteration}-{uuid.uuid4().hex}"
            before = {p: usage(lab.nodes[p].pid) for p in "abc"}
            db_before = catalog_sizes(lab)
            start = time.monotonic()
            fd_sample = None
            with Sampler(lab, dest, start) as monitor:
                job = None
                if args.mode == "native":
                    elapsed = copy_native(src, dest)
                elif args.mode == "copy":
                    lab.run("c", "copy", local_share, src.name, shares["c"], dest.name)
                    elapsed = time.monotonic() - start
                elif args.mode == "oneshot":
                    lab.run("c", "remote", lab.fp["b"], lab.addr["b"], "download", shares["b"], src.name,
                            shares["c"], dest.name)
                    elapsed = time.monotonic() - start
                else:
                    if args.mode in ("direct", "upload"):
                        endpoint = "b" if args.mode == "direct" else "a"
                        from_share = shares[endpoint]
                        job, _ = lab.submit_direct("a", "c", from_share, src.name, shares["c"], dest.name,
                                                   source=endpoint, checkpoint_kib=args.checkpoint_kib)
                    else:
                        job = str(uuid.uuid4())
                        share = local_share if args.mode == "local" else shares["b"]
                        cmd = ["transfers", "submit", share, src.name, shares["c"], dest.name,
                               "--id", job, "--checkpoint-kib", str(args.checkpoint_kib)]
                        if args.mode == "download":
                            cmd += ["--source", lab.fp["b"]]
                        lab.run("c", *cmd)
                    deadline = time.monotonic() + 1800
                    while True:
                        status = lab.run("c", "transfers", "inspect", job)
                        if args.fds and status.get("state") == "running" and shutil.which("lsof"):
                            current = count_fds(lab.nodes["c"].pid)
                            if current is not None:
                                fd_sample = max(fd_sample or 0, current)
                        if status.get("state") in TERMINAL:
                            break
                        if time.monotonic() > deadline:
                            raise TimeoutError("transfer did not finish")
                        time.sleep(.01 if args.count == 1 else .05)
                    elapsed = time.monotonic() - start
                    if status.get("state") != "completed":
                        raise RuntimeError(f"transfer ended {status.get('state')}: {status.get('reason')}")
            if job and status.get("verified") != total:
                raise AssertionError("incorrect verified byte count")
            valid = compare(src, dest)
            if not valid:
                raise AssertionError("destination content mismatch")
            after = {p: usage(lab.nodes[p].pid) for p in "abc"}
            db_after = catalog_sizes(lab)
            sample = {"kind": "sample", "mode": args.mode, "iteration": iteration + 1,
                      "files": args.count, "bytes": total, "shape": args.shape,
                      "wall_seconds": elapsed, "files_per_second": args.count / elapsed,
                      "mib_per_second": total / MIB / elapsed, "verified_sha256": True,
                      "catalog_bytes": {"before": db_before, "after": db_after,
                                        "growth": {k: db_after[k] - db_before[k] for k in db_before}},
                      "job": job, "profile": [row for row in profile_rows if row.get("job") == job] if job else [],
                      "rss_bytes": {p: after[p][0] if after[p] else None for p in "abc"},
                      "cpu_seconds_delta": {p: round(after[p][1] - before[p][1], 4) if after[p] and before[p] else None for p in "abc"},
                      **monitor.result(elapsed), "fd_sample": fd_sample,
                      "checkpoint_kib":args.checkpoint_kib, "buffer_kib":args.buffer_kib,
                      "limits": {"profile_output_available": bool(profile_rows), "native_is_reference_only": args.mode == "native"}}
            samples.append(sample)
            emit(**sample)
            for path in (src, dest):
                if path.is_dir():
                    shutil.rmtree(path)
                else:
                    path.unlink()
        times = [s["wall_seconds"] for s in samples]
        ordered = sorted(times)
        for p in "abc":
            lab.stop(p)
        for thread in readers.values():
            thread.join(timeout=1)
        emit(kind="profile", records=profile_rows)
        emit(kind="summary", mode=args.mode, samples=len(times), median_seconds=statistics.median(times),
             range_seconds=[ordered[0], ordered[-1]], median_files_per_second=args.count / statistics.median(times),
             median_mib_per_second=(total / MIB) / statistics.median(times),
             profile_records=len(profile_rows), note="wall time includes submit and polling; RSS/CPU are endpoint samples")



if __name__ == "__main__":
    main()
