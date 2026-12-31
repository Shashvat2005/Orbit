"""Bounded release CLI benchmark. Two disposable profiles, loopback only, no real credentials."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
from select import select
import shutil
import statistics
import subprocess as sp
import tempfile
import time

BINARY = Path(__file__).resolve().parents[1] / "target/release/orbit"
clock = time.perf_counter


def report(name, samples):
    msg = f"{name} ({len(samples)}) median {statistics.median(samples):.3f} ms"
    if len(samples) >= 20:
        msg += f", p95 {sorted(samples)[math.ceil(0.95 * len(samples)) - 1]:.3f} ms"
    print(msg, flush=True)


def measure(name, count, op):
    times = []
    for _ in range(count):
        start = clock()
        op()
        times.append(1000 * (clock() - start))
    report(name, times)
    return statistics.median(times)


def usage(pid):
    data = sp.check_output(["ps", "-p", str(pid), "-o", "rss=", "-o", "time="], text=True)
    rss, cpu = data.split()
    minutes, seconds = cpu.split(":")
    return int(rss), int(minutes) * 60 + float(seconds)


def bench(home):
    env = dict(os.environ, HOME=str(home))

    def cmd(profile, *args):
        return [str(BINARY), "--json", "--test-store", "--profile", profile, *args]

    def run(profile, *args, card=None):
        proc = sp.run(cmd(profile, *args), env=env, timeout=25, capture_output=True,
                      text=True, input=json.dumps(card) if card else None, check=True)
        return json.loads(proc.stdout)

    launches = []

    @contextmanager
    def listen(name):
        start = clock()
        proc = sp.Popen(cmd(name, "node", "start"), env=env, stdout=sp.PIPE)
        try:
            if not select([proc.stdout], [], [], 8)[0]:
                raise TimeoutError("node readiness")
            address = json.loads(proc.stdout.readline())["address"]
            launches.append((clock() - start) * 1000)
            assert address.startswith("127.0.0.1:")
            yield proc, address
        finally:
            try:
                if proc.poll() is None:
                    run(name, "node", "stop")
                    proc.wait(timeout=4)
            finally:
                if proc.poll() is None:
                    proc.kill()
                proc.wait()
                proc.stdout.close()

    a, b = [run(p, "device", "init")["fingerprint"] for p in ("a", "b")]
    with listen("a") as (_, address), listen("b"):
        invite = run("a", "pair", "invite")
        response = run("b", "pair", "accept", card=invite)
        run("a", "pair", "approve", invite["id"], b, card=response)
        run("b", "pair", "approve", invite["id"], a, "--connect", address)

    def sandbox(profile):
        vol = run(profile, "sandbox", "register", "bench", "--sample")
        return run(profile, "shares", "add", vol["id"], "--write")["id"]

    source, dest = sandbox("a"), sandbox("b")
    run("a", "shares", "grant", source, b)
    files = home / ".orbit-dev/profiles/a/slots/bench/files"
    for n in [1000, 10000]:
        directory = files / str(n)
        directory.mkdir()
        for i in range(n):
            (directory / str(i)).touch(exist_ok=False)
    sizes = [1, 16, 64]
    for size in sizes:
        with (files / f"{size}m").open("xb") as f:
            for _ in range(size):
                f.write(b"x" * 1048576)

    reconnect = []
    for _ in range(5):
        with listen("a") as (_, address), listen("b"):
            start = clock()
            assert run("b", "remote", a, address, "ping")["ok"]
            reconnect.append(1000 * (clock() - start))
    report("Startup until ready", launches)
    report("First authenticated ping after restart", reconnect)

    with listen("a") as (server, address), listen("b"):
        def remote(*args):
            return run("b", "remote", a, address, *args)

        rss, before = usage(server.pid)
        start = clock()
        time.sleep(3)
        _, after = usage(server.pid)
        print(f"Idle server RSS {rss} KiB, {(after - before) * 100 / (clock() - start):.2f}% of one CPU over 3s")
        measure("Local status", 21, lambda: run("a", "status"))
        measure("Authenticated ping", 25, lambda: remote("ping"))
        measure("Shares", 25, lambda: remote("shares"))
        measure("Stat", 25, lambda: remote("stat", source, "hello.txt"))
        for n in ("1000", "10000"):
            measure(f"First 100/{n}", 25, lambda: remote("browse", source, n))
        with ThreadPoolExecutor(4) as workers:
            def concurrent():
                responses = list(workers.map(lambda _: remote("ping"), range(4)))
                assert all(r["ok"] for r in responses)
            measure("Batch of four concurrent pings", 10, concurrent)

        for size in sizes:
            times = []
            for i in range(3):
                start = clock()
                receipt = remote("download", source, f"{size}m", dest, f"copy-{size}-{i}")
                times.append(clock() - start)
                assert receipt["bytes"] == size * 1048576
            print(f"{size} MiB verified download (3) median {size/statistics.median(times):.2f} MiB/s")

        # Sample separately so ps overhead is excluded from throughput.
        proc = sp.Popen(cmd("b", "remote", a, address, "download", source, "64m", dest, "sample"),
                        stdout=sp.PIPE, env=env)
        try:
            peak = [0, 0]
            samples = 0
            deadline = clock() + 20
            while proc.poll() is None and clock() < deadline:
                try:
                    pair = [usage(pid)[0] for pid in (server.pid, proc.pid)]
                except (sp.CalledProcessError, ValueError):
                    break
                peak = list(map(max, peak, pair))
                samples += 1
                time.sleep(0.01)
            assert proc.wait(timeout=2) == 0
            print(f"Sampled 64 MiB transfer peak server/client RSS {peak} KiB ({samples} samples)")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
            proc.stdout.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="orbit-bench-") as root:
        if shutil.disk_usage(root).free < 2 * 1024**3:
            raise SystemExit("Need at least 2 GiB free for bounded benchmarks")
        bench(Path(root))
