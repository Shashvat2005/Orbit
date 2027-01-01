#!/usr/bin/env python3
"""Bounded, disposable loopback transfer measurements using a release binary.

Single samples include CLI polling and filesystem cache effects. Sampling can miss
short-lived peaks or staging files; output is JSON Lines, not a cold-disk claim.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading
import time
import uuid

from three_nodes import Lab

MIB = 1024 * 1024
BINARY = Path(__file__).resolve().parents[1] / "target/release/orbit"
TERMINAL = {"completed", "failed", "partial", "cancelled", "conflict",
            "waiting_network", "waiting_authorization","waiting_storage"}


def emit(**record):
    print(json.dumps(record, separators=(",", ":")), flush=True)


def database_bytes(lab):
    result = {}
    for profile in "abc":
        root = lab.home / ".orbit-dev" / "profiles" / profile
        result[profile] = sum(p.stat().st_size for p in root.glob("catalog.sqlite3*") if p.is_file())
    return result


def tree_bytes(root):
    total = 0
    if root.is_file() and not root.is_symlink():
        try:
            return root.stat().st_size
        except FileNotFoundError:
            return 0
    if root.exists():
        for directory, _, names in os.walk(root, followlinks=False):
            for name in names:
                try:
                    path = Path(directory) / name
                    if not path.is_symlink():
                        total += path.stat().st_size
                except FileNotFoundError:
                    pass
    return total


def usage(pid):
    try:
        row = subprocess.check_output(["ps", "-p", str(pid), "-o", "rss=", "-o", "time="],
                                      text=True, stderr=subprocess.DEVNULL).split()
        fields = row[1].split(":")
        seconds = sum(float(value) * 60 ** i for i, value in enumerate(reversed(fields)))
        return int(row[0]) * 1024, seconds
    except (subprocess.CalledProcessError, ValueError, IndexError):
        return None


class Sampler:
    def __init__(self, lab, dest, start):
        self.lab, self.dest, self.start = lab, dest, start
        self.stop_event = threading.Event()
        self.peak = {p: 0 for p in "abc"}
        self.peak_total = 0
        self.cpu_first, self.cpu_last = {}, {}
        self.stage_peak = 0
        self.first_stage = None
        self.samples = 0
        self.thread = threading.Thread(target=self.sample, daemon=True)
        self.first = threading.Thread(target=self.observe_stage, daemon=True)

    def observe_stage(self):
        stage = self.lab.home / ".orbit-dev" / "profiles" / "c" / "staging"
        while not self.stop_event.is_set():
            observed = tree_bytes(stage)
            self.stage_peak = max(observed, self.stage_peak)
            if observed and self.first_stage is None:
                self.first_stage = time.monotonic() - self.start
            self.stop_event.wait(0.005 if self.first_stage is None else 0.025)

    def sample(self):
        while not self.stop_event.is_set():
            total = 0
            for p, proc in list(self.lab.nodes.items()):
                reading = usage(proc.pid)
                if reading:
                    rss, cpu = reading
                    self.peak[p] = max(self.peak[p], rss)
                    total += rss
                    self.cpu_first.setdefault(p, cpu)
                    self.cpu_last[p] = cpu
            self.peak_total = max(self.peak_total, total)
            self.samples += 1
            self.stop_event.wait(0.05)

    def __enter__(self):
        self.first.start()
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stop_event.set()
        self.thread.join()
        self.first.join()

    def result(self, elapsed):
        return {"rss_peak_bytes": self.peak, "rss_total_sampled_peak_bytes": self.peak_total,
                "cpu_percent_one_core": {p: round(100 * (v - self.cpu_first[p]) / elapsed, 2)
                                         for p, v in self.cpu_last.items()},
                "sample_count": self.samples,
                "staging_sampled_high_water_bytes": self.stage_peak,
                "first_observed_staging_seconds": self.first_stage}


def fixture(path, size):
    # An incompressible, physically written chunk avoids sparse-file throughput.
    chunk = os.urandom(MIB)
    with path.open("xb") as out:
        for _ in range(size // MIB):
            out.write(chunk)
        out.write(chunk[:size % MIB])


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(MIB), b""):
            h.update(chunk)
    return h.digest()


def compare(source, dest):
    if source.is_file():
        return dest.is_file() and digest(source) == digest(dest)
    if not dest.is_dir():
        return False
    files = sorted(p.relative_to(source) for p in source.rglob("*") if p.is_file())
    copies = sorted(p.relative_to(dest) for p in dest.rglob("*") if p.is_file())
    return files == copies and all(digest(source / p) == digest(dest / p) for p in files)


def run_sample(lab, name, source_share, source_path, dest_share, dest_root,
               source_file, *, mode, size, checkpoint=4096):
    target = "out-" + uuid.uuid4().hex
    dest = dest_root / target
    db_before = database_bytes(lab)
    started = time.monotonic()
    with Sampler(lab, dest, started) as sampler:
        if mode in ("upload", "direct"):
            source = "a" if mode == "upload" else "b"
            job, _ = lab.submit_direct("a", "c", source_share, source_path,
                                       dest_share, target, source=source,
                                       checkpoint_kib=checkpoint)
        else:
            job = str(uuid.uuid4())
            args = ["transfers", "submit", source_share, source_path, dest_share,
                    target, "--id", job, "--checkpoint-kib", str(checkpoint)]
            if mode == "download":
                args += ["--source", lab.fp["b"]]
            lab.run("c", *args)
        milestone = 0
        deadline = time.monotonic() + 1800
        while True:
            status = lab.run("c", "transfers", "inspect", job)
            if status.get("state") in TERMINAL:
                break
            if source_file.is_dir() and status.get("completed_items",0)//1000 > milestone:
                milestone = status["completed_items"]//1000
                emit(kind="progress",name=name,completed_items=status["completed_items"])
            if time.monotonic() >= deadline:
                raise TimeoutError(f"{name}: transfer did not finish")
            time.sleep(0.02 if not source_file.is_dir() else 0.2)
        elapsed = time.monotonic() - started
    if status.get("state") != "completed":
        raise RuntimeError(f"{name}: transfer ended {status.get('state')}: {status.get('reason')}")
    verified = compare(source_file, dest)
    if not verified or status["verified"] != size:
        raise AssertionError(f"{name}: source and destination differ")
    after = database_bytes(lab)
    emit(kind="transfer", name=name, mode=mode, bytes=size, elapsed_seconds=elapsed,
         mib_per_second=size / MIB / elapsed, checkpoint_kib=checkpoint,
         verified_content=verified, job_status=status,
         database_growth_bytes={p: after[p] - db_before[p] for p in "abc"},
         **sampler.result(elapsed))
    if dest.is_dir():
        shutil.rmtree(dest)
    else:
        dest.unlink()


def interrupted(lab, shares, roots):
    path = roots["b"] / "resume.bin"
    fixture(path,128*MIB)
    job = str(uuid.uuid4())
    sent = lambda: lab.run("b","transfers","traffic")["sent"]
    before = sent()
    lab.run("c","transfers","submit",shares["b"],path.name,shares["c"],path.name,
            "--source",lab.fp["b"],"--id",job,"--checkpoint-kib",8192)
    stage = lab.home / ".orbit-dev" / "profiles" / "c" / "staging"
    deadline = time.monotonic()+30
    while tree_bytes(stage)<30*MIB:
        if time.monotonic() > deadline:
            raise TimeoutError("no stage after 30s")
        time.sleep(.002)
    lab.stop("c",kill=True)
    saved = lab.run("c","transfers","inspect",job)["checkpointed"]
    assert 0 < saved < path.stat().st_size
    start = time.monotonic()
    lab.start("c",jobs=2)
    while lab.run("c","transfers","inspect",job)["checkpointed"] <= saved:
        if time.monotonic()-start>30:
            raise TimeoutError("no recovery checkpoint")
        time.sleep(.01)
    first = time.monotonic()-start
    status = lab.wait("c",job,"completed",timeout=60)
    duration = time.monotonic()-start
    assert compare(path, roots["c"]/path.name)
    emit(kind="restart",saved=saved,restart_to_new_checkpoint=first,
         seconds_to_completion=duration,excess_sent=sent()-before-status["verified"],
         verified=status["verified"], attempts=status["attempts"])
    path.unlink()
    (roots["c"]/path.name).unlink()


def parallel(lab, shares, local, roots):
    fixture(roots["b"]/"parallel",64*MIB)
    fixture(roots["a"]/"parallel",64*MIB)
    for jobs in (1,2):
        lab.stop("c")
        lab.start("c",jobs=jobs)
        start=time.monotonic()
        ids=[]
        for source,destination in [("b",shares["c"]),("a",local)]:
            ids.append(lab.run("c","transfers","submit",shares[source],"parallel",
                         destination,"parallel","--source",lab.fp[source])["id"])
        for job in ids:
            lab.wait("c",job,"completed",timeout=60)
        duration=time.monotonic()-start
        for source,directory in [("b",roots["c"]),("a",lab.files("c","local"))]:
            assert compare(roots[source]/"parallel",directory/"parallel")
            (directory/"parallel").unlink()
        emit(kind="concurrency",workers=jobs,seconds=duration,mib_per_second=128/duration)


def small_files(lab,roots,shares,count):
    directory = roots["b"] / f"files-{count}"
    directory.mkdir()
    for i in range(count):
        (directory / str(i)).write_bytes((str(i) * 40).encode())
    total = sum(p.stat().st_size for p in directory.iterdir())
    run_sample(lab, f"small-files-{count}", shares["b"], directory.name, shares["c"],
               roots["c"], directory, mode="download", size=total)
    shutil.rmtree(directory)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quick", action="store_true", help="smaller smoke measurements")
    parser.add_argument("--many", action="store_true", help="also measure 10,000 small files")
    tiny = parser.add_mutually_exclusive_group()
    tiny.add_argument("--many-only", action="store_true", help="measure only the 10,000-file directory")
    tiny.add_argument("--tiny-count", type=int, choices=(100, 1000, 10000), nargs="+",
                      help="run only the named historical tiny-file workloads")
    args = parser.parse_args()
    if not BINARY.is_file():
        parser.error(f"release binary missing: {BINARY}")
    with Lab(BINARY) as lab:
        free = shutil.disk_usage(lab.home).free
        if free < 10 * 1024**3:
            raise SystemExit("at least 10 GiB free is required")
        emit(kind="environment", free_bytes=free, cache="uncontrolled; fixtures recently written",
             sampling="50 ms plus ps and filesystem traversal; can miss peaks", quick=args.quick)
        for p in "abc":
            lab.init(p)
        lab.start("c", jobs=2)
        for x, y in (("a", "b"), ("a", "c"), ("b", "c")):
            lab.pair(x, y)
        shares = {p: lab.share(p, p) for p in "abc"}
        local = lab.share("c", "local")
        lab.run("b", "shares", "grant", shares["b"], lab.fp["c"])
        lab.run("b", "shares", "grant", shares["b"], lab.fp["a"])
        lab.run("c", "shares", "grant", shares["c"], lab.fp["a"], "--write")
        lab.run("a", "shares", "grant", shares["a"], lab.fp["c"])
        lab.route("c", "b", "b")
        lab.route("c", "a", "a")
        roots = {p: lab.files(p, p) for p in "abc"}
        local_root = lab.files("c", "local")
        if args.many_only or args.tiny_count:
            for count in args.tiny_count or [10000]:
                small_files(lab, roots, shares, count)
            return
        if not args.quick:
            baseline = {p: usage(proc.pid) for p,proc in lab.nodes.items()}
            start = time.monotonic()
            time.sleep(3)
            for p,proc in lab.nodes.items():
                rss, cpu = usage(proc.pid)
                emit(kind="idle",node=p,rss=rss,cpu_one_core=100*(cpu-baseline[p][1])/(time.monotonic()-start))
        sizes = [1, 16] if args.quick else [1, 16, 64, 256, 1024]
        for size in sizes:
            for mode, profile, share in (("local", "c", local), ("download", "b", shares["b"])):
                root = local_root if mode == "local" else roots[profile]
                path = root / "fixture.bin"
                fixture(path, size * MIB)
                run_sample(lab, f"{size}MiB-{mode}", share, path.name, shares["c"], roots["c"],
                           path, mode=mode, size=size * MIB)
                path.unlink()
        size = (1 if args.quick else 64) * MIB
        for mode, p in (("upload", "a"), ("direct", "b")):
            path = roots[p] / "fixture.bin"
            fixture(path, size)
            run_sample(lab, mode, shares[p], path.name, shares["c"], roots["c"], path,
                       mode=mode, size=size)
            path.unlink()
        path = roots["b"] / "checkpoint.bin"
        fixture(path, size)
        for checkpoint in (256, 1024, 4096, 8192, 16384):
            run_sample(lab, f"checkpoint-{checkpoint}", shares["b"], path.name, shares["c"],
                       roots["c"], path, mode="download", size=size, checkpoint=checkpoint)
        path.unlink()
        if not args.quick:
            interrupted(lab,shares,roots)
            parallel(lab,shares,local,roots)
        for count in ([50] if args.quick else [1000]) + ([10000] if args.many else []):
            small_files(lab,roots,shares,count)
        mixed = roots["b"] / "mixed"
        for i, n in enumerate((37, 4096, 65536, MIB)):
            parent = mixed / f"level-{i}" / "nested"
            parent.mkdir(parents=True)
            fixture(parent / "data", n)
        run_sample(lab, "nested-mixed", shares["b"], mixed.name, shares["c"], roots["c"],
                   mixed, mode="download", size=sum((37, 4096, 65536, MIB)))
        shutil.rmtree(mixed)


if __name__ == "__main__":
    main()
