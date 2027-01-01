"""Release latency baseline using only disposable loopback profiles."""
import json
import math
import os
from pathlib import Path
import re
import select
import statistics
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/release/orbit"
EXAMPLE = ROOT / "target/release/examples/latency"


def report(name, samples):
    ordered = sorted(samples)
    p95 = ordered[math.ceil(0.95 * len(ordered)) - 1]
    print(f"{name} ({len(samples)}): median {statistics.median(samples):.3f} ms, p95 {p95:.3f} ms", flush=True)


def main():
    if not BINARY.is_file() or not EXAMPLE.is_file():
        raise SystemExit("Build release orbit and the latency example first")
    with tempfile.TemporaryDirectory(prefix="orbit-latency-") as temp:
        home = Path(temp)
        env = dict(os.environ, HOME=str(home))

        def cmd(profile, *args):
            return [str(BINARY), "--json", "--test-store", "--profile", profile, *args]

        def run(profile, *args, card=None):
            result = sp.run(cmd(profile, *args), env=env, input=json.dumps(card) if card else None,
                            capture_output=True, text=True, timeout=25, check=True)
            return json.loads(result.stdout)

        def measure(name, n, op):
            values = []
            for _ in range(n):
                start = time.perf_counter()
                op()
                values.append((time.perf_counter() - start) * 1000)
            report(name, values)

        measure("CLI process spawn --version", 25,
                lambda: sp.run([str(BINARY), "--version"], env=env, capture_output=True, check=True))
        for profile in ("a", "b"):
            run(profile, "device", "init")
        a = run("a", "device", "info")["fingerprint"]
        b = run("b", "device", "info")["fingerprint"]
        invite = run("a", "pair", "invite")
        response = run("b", "pair", "accept", card=invite)
        run("a", "pair", "approve", invite["id"], b, card=response)

        traced_env = dict(env, ORBIT_LATENCY_TRACE="1")
        log = home / "timing.txt"
        with log.open("w") as trace:
            server = sp.Popen(cmd("a", "node", "start"), env=traced_env, stderr=trace, stdout=sp.PIPE, text=True)
        client_node = sp.Popen(cmd("b", "node", "start"), env=env, stdout=sp.PIPE, text=True)
        try:
            pending = {server.stdout, client_node.stdout}
            ready_at = time.monotonic() + 8
            while pending and time.monotonic() < ready_at:
                ready, _, _ = select.select(list(pending), [], [], max(0, ready_at - time.monotonic()))
                for stream in ready:
                    pending.remove(stream)
            if pending:
                raise TimeoutError("loopback node startup")
            address = json.loads(server.stdout.readline())["address"]
            client_address = json.loads(client_node.stdout.readline())["address"]
            assert address.startswith("127.0.0.1:") and client_address.startswith("127.0.0.1:")
            run("b", "pair", "approve", invite["id"], a, "--connect", address)
            volume = run("a", "sandbox", "register", "latency", "--sample")
            share = run("a", "shares", "add", volume["id"], "--write")["id"]
            run("a", "shares", "grant", share, b)

            # Each CLI ping opens a fresh process, TCP connection, TLS session, and protocol hello.
            measure("fresh CLI authenticated ping", 25,
                    lambda: run("b", "remote", a, address, "ping"))

            # The Rust example measures library calls without process startup in the timed region.
            fresh = []
            for _ in range(25):
                proc = sp.run(cmd("b","remote",a,address,"ping"),env=traced_env,timeout=15,
                              capture_output=True,text=True,check=True)
                match = re.search(r"ORBIT_SETUP total_ms=([0-9.]+) signing_key_ms=([0-9.]+)",proc.stderr)
                fresh.append(tuple(map(float, match.groups())))
            report("fresh TLS client configuration incl. key", [v[0] for v in fresh])
            report("fresh signing key load and validation", [v[1] for v in fresh])
            session = sp.run([str(EXAMPLE), "session", str(home), "b", "a", address, a, share],
                             env=traced_env, capture_output=True, text=True, check=True)
            print(session.stdout, end="")
            server_samples = re.findall(r"ORBIT_PING process_us=([0-9]+) write_us=([0-9]+)", log.read_text())[-25:]
            assert len(server_samples) == 25
            report("server ping authorization and dispatch", [int(v[0])/1000 for v in server_samples])
            report("server encode, TLS response write and flush", [int(v[1])/1000 for v in server_samples])
            tcp, tls = [], []
            for line in session.stderr.splitlines():
                match = re.fullmatch(r"ORBIT_LATENCY tcp_connect_ms=([0-9.]+) tls_handshake_ms=([0-9.]+)", line)
                if match:
                    tcp.append(float(match.group(1)))
                    tls.append(float(match.group(2)))
            if len(tcp) >= 25:
                report("TCP connect", tcp[:25])
                report("TLS handshake", tls[:25])
            else:
                raise RuntimeError(f"expected at least 25 private transport timing samples, got {len(tcp)}")
        finally:
            for profile in ("b", "a"):
                try:
                    run(profile, "node", "stop")
                except Exception:
                    pass
            for proc in (client_node, server):
                if proc.poll() is None:
                    try:
                        proc.wait(timeout=3)
                    except sp.TimeoutExpired:
                        proc.kill()
                        proc.wait()
                if proc.stdout:
                    proc.stdout.close()


if __name__ == "__main__":
    main()
