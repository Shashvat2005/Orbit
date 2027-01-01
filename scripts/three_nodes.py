#!/usr/bin/env python3
"""Reproducible, loopback-only three-node transfer walkthrough and failure lab.

The CLI contract here is intentionally small enough for other local harnesses to
import: ``Lab(binary)`` owns one disposable HOME and provides node, pairing,
share, and transfer helpers. No real profile or storage path is touched.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess as sp
import tempfile
import time
import uuid


class Lab:
    def __init__(self, binary: Path):
        self.binary = Path(binary).resolve()
        self._tmp = tempfile.TemporaryDirectory(prefix="orbit-three-")
        self.home = Path(self._tmp.name)
        self.env = dict(os.environ, HOME=str(self.home))
        self.nodes: dict[str, sp.Popen] = {}
        self.addr: dict[str, str] = {}
        self.fp: dict[str, str] = {}

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for profile in list(self.nodes):
            self.stop(profile)
        self._tmp.cleanup()

    def _cmd(self, profile, *args):
        return [str(self.binary), "--json", "--test-store", "--profile", profile, *map(str, args)]

    def run(self, profile, *args, card=None):
        proc = sp.run(self._cmd(profile, *args), env=self.env, timeout=25,
                      capture_output=True, text=True,
                      input=json.dumps(card) if card is not None else None)
        if proc.returncode:
            raise RuntimeError(f"orbit command failed ({proc.returncode}): {' '.join(map(str, args))}\n{proc.stderr[-1200:]}")
        try:
            return json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"orbit did not return JSON for {' '.join(map(str, args))}") from exc

    def fail(self, profile, *args):
        proc = sp.run(self._cmd(profile, *args), env=self.env, timeout=25,
                      capture_output=True, text=True)
        if proc.returncode == 0:
            raise AssertionError(f"expected command failure: {' '.join(map(str, args))}")
        try:
            return json.loads(proc.stdout)
        except json.JSONDecodeError:
            return {"error": proc.stderr.strip()[-1200:]}

    def init(self, profile):
        result = self.run(profile, "device", "init")
        self.fp[profile] = result["fingerprint"]
        return result

    def start(self, profile, jobs=1):
        if profile in self.nodes and self.nodes[profile].poll() is None:
            return self.nodes[profile]
        proc = sp.Popen(self._cmd(profile, "node", "start", "--jobs", str(jobs)), env=self.env,
                        stdout=sp.PIPE, stderr=sp.PIPE, text=True, bufsize=1)
        self.nodes[profile] = proc
        try:
            ready = _read_json_line(proc, 12, f"{profile} node readiness")
            address = ready["address"]
            if not address.startswith("127.0.0.1:"):
                raise RuntimeError(f"node did not bind loopback: {address!r}")
            self.addr[profile] = address
            return proc
        except BaseException:
            self.stop(profile, kill=True)
            raise

    def stop(self, profile, kill=False):
        proc = self.nodes.pop(profile, None)
        if proc is None:
            return
        try:
            if proc.poll() is None and not kill:
                try:
                    self.run(profile, "node", "stop")
                    proc.wait(timeout=4)
                except (RuntimeError, sp.TimeoutExpired):
                    kill = True
            if proc.poll() is None and kill:
                proc.kill()
            proc.wait(timeout=4)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=4)
        finally:
            for stream in (proc.stdout, proc.stderr):
                if stream:
                    stream.close()

    def pair(self, inviter, joiner):
        if inviter not in self.fp or joiner not in self.fp:
            raise ValueError("initialize both profiles before pairing")
        self.start(inviter)
        self.start(joiner)
        offer = self.run(inviter, "pair", "invite")
        reply = self.run(joiner, "pair", "accept", card=offer)
        self.run(inviter, "pair", "approve", offer["id"], self.fp[joiner], card=reply)
        self.run(joiner, "pair", "approve", offer["id"], self.fp[inviter],
                 "--connect", self.addr[inviter])
        return offer["id"]

    def share(self, profile, slot):
        volume = self.run(profile, "sandbox", "register", slot, "--sample")
        return self.run(profile, "shares", "add", volume["id"], "--write")["id"]

    def read_share(self, profile, slot):
        volume = self.run(profile, "sandbox", "register", slot, "--sample")
        return self.run(profile, "shares", "add", volume["id"])["id"]

    def files(self, profile, slot):
        return self.home / ".orbit-dev" / "profiles" / profile / "slots" / slot / "files"

    def wait(self, profile, jobid, states, timeout=30):
        if isinstance(states, str):
            states = {states}
        else:
            states = set(states)
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = self.run(profile, "transfers", "inspect", jobid)
            state = last.get("state")
            if state in states:
                return last
            time.sleep(0.1)
        raise TimeoutError(f"transfer {jobid} timed out; wanted {sorted(states)}, last={last!r}")

    def route(self, destination, peer, source):
        return self.run(destination, "transfers", "route", self.fp[peer], self.addr[source])

    def submit_direct(self, initiator, destination, from_share, from_path,
                      to_share, to_path, *, source=None, rate=None,
                      checkpoint_kib=1024, jobid=None):
        jobid = jobid or str(uuid.uuid4())
        args = ["transfers", "submit", from_share, from_path,
                to_share, to_path, "--id", jobid]
        if source is not None:
            args += ["--source", self.fp[source]]
        if rate is not None:
            args += ["--rate", str(rate)]
        args += ["--checkpoint-kib", str(checkpoint_kib)]
        result = self.run(initiator, "remote", self.fp[destination], self.addr[destination], *args)
        return jobid, result

def _read_json_line(proc, timeout, label):
    if proc.stdout is None:
        raise RuntimeError(f"{label}: missing stdout")
    # readline itself can block, so use a short-lived helper thread via executor.
    from concurrent.futures import ThreadPoolExecutor, TimeoutError as FutureTimeout
    pool = ThreadPoolExecutor(1)
    future = pool.submit(proc.stdout.readline)
    try:
        line = future.result(timeout=timeout)
    except FutureTimeout as exc:
        raise TimeoutError(label) from exc
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
    if not line:
        raise RuntimeError(f"{label}: node exited ({proc.poll()})")
    return json.loads(line)


def _loopback_capacity():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))


def walkthrough(binary, extended=False):
    with Lab(binary) as lab:
        for profile in "abc":
            lab.init(profile)
        # Pair the complete mesh, as the transfer path authenticates B and C
        # independently while C is the durable job owner.
        for x, y in (("a", "b"), ("a", "c"), ("b", "c")):
            lab.pair(x, y)
        shares = {p: lab.share(p, p) for p in "abc"}
        lab.run("b", "shares", "grant", shares["b"], lab.fp["a"])
        lab.run("b", "shares", "grant", shares["b"], lab.fp["c"])
        lab.run("c", "shares", "grant", shares["c"], lab.fp["a"], "--write")

        payload = bytes((i * 37 + 11) % 251 for i in range(8 * 1024 * 1024))
        (lab.files("b", "b") / "payload.bin").write_bytes(payload)
        # C pins B's current loopback route. B is restarted so the route is
        # explicitly refreshed after its listener gets a new ephemeral port.
        lab.stop("b")
        lab.start("b")
        lab.route("c", "b", "b")
        jobid, _ = lab.submit_direct("a", "c", shares["b"], "payload.bin",
                                     shares["c"], "received.bin", source="b",
                                     rate=2 * 1024 * 1024, checkpoint_kib=256)
        # A's remote polling proves that the acceptance response was durable
        # and observable before its local node process is forcibly stopped.
        deadline = time.monotonic() + 8
        remote_progress = None
        while time.monotonic() < deadline:
            remote_progress = lab.run("a", "remote", lab.fp["c"], lab.addr["c"],
                                      "transfers", "inspect", jobid)
            if remote_progress.get("checkpointed", 0) >= 256 * 1024:
                break
            time.sleep(0.1)
        else:
            raise TimeoutError(f"A did not observe a durable checkpoint; last={remote_progress!r}")
        assert 0 < remote_progress["checkpointed"] < len(payload)
        # Kill both an actual observing CLI and A's foreground node.
        with sp.Popen(lab._cmd("a","remote",lab.fp["c"],lab.addr["c"],"transfers",
                               "watch",jobid,"--interval-ms","250"),
                      env=lab.env,stdout=sp.PIPE,text=True) as observer:
            try:
                live = _read_json_line(observer, 5, "remote watch")
                assert live["state"] == "running"
                lab.stop("a", kill=True)
            finally:
                observer.kill()
                observer.wait(timeout=5)
        # Job work belongs to C; killing A's listener must not interrupt it.
        completed = lab.wait("c", jobid, "completed", timeout=30)
        record = lab.run("c", "history", "inspect", jobid)["job"]
        assert record["controller"] == lab.fp["a"] and record["source_device"] == lab.fp["b"]
        assert record["destination_device"] == completed["owner"] and record["direction"] == "direct"
        assert record["state"] == "completed" and record["network_received"] == len(payload)
        lab.start("a")
        inspected = lab.run("a", "remote", lab.fp["c"], lab.addr["c"], "transfers", "inspect", jobid)
        if inspected.get("state") != "completed":
            raise AssertionError("completed job was not observable from its initiator")
        timeline = lab.run("a", "remote", lab.fp["c"], lab.addr["c"], "transfers", "events", jobid)
        assert timeline["events"][-1]["outcome"] == "completed"
        assert all("digest" not in event and "item_id" not in event for event in timeline["events"])
        got = (lab.files("c", "c") / "received.bin").read_bytes()
        if got != payload or completed.get("verified") != len(payload):
            raise AssertionError("destination bytes or verification evidence did not match")
        traffic = {p: lab.run(p, "transfers", "traffic") for p in "abc"}
        if (traffic["b"].get("sent") != len(payload)
                or traffic["c"].get("received") != len(payload)
                or traffic["a"].get("sent", 0) != 0
                or traffic["a"].get("received", 0) != 0):
            raise AssertionError("payload traffic counters did not record the transfer")
        print(json.dumps({"demo": "passed", "bytes": len(got),
                          "verified": True, "job_survived_initiator": True,
                          "traffic":traffic, "checkpoint_before_kill":remote_progress["checkpointed"]}, separators=(",", ":")))
        if extended:
            _extended(lab, shares)


def _extended(lab, shares):
    """Exercise recovery and authorization edges using phase-3 CLI commands."""
    # Remote A requests a C-local copy. A has source-read and destination-write
    # grants, and the transfer must not count network payload.
    c_read = lab.read_share("c", "c-read")
    c_write = lab.share("c", "c-write")
    lab.run("c", "shares", "grant", c_read, lab.fp["a"])
    lab.run("c", "shares", "grant", c_write, lab.fp["a"], "--write")
    (lab.files("c", "c-read") / "same-host.bin").write_bytes(b"S" * 16384)
    local_id, _ = lab.submit_direct("a", "c", c_read, "same-host.bin",
                                    c_write, "same-host.out")
    local_done = lab.wait("c", local_id, "completed", timeout=20)
    if local_done.get("network_received", -1) != 0:
        raise AssertionError("same-host remote C copy unexpectedly used payload network")

    # Idempotency: retry the exact request after the acceptance response is
    # discarded. The same UUID must identify the same durable job.
    (lab.files("b", "b") / "retry.bin").write_bytes(b"retry" * 8192)
    ident = str(uuid.uuid4())
    first = lab.submit_direct("a", "c", shares["b"], "retry.bin", shares["c"],
                              "retry.out", source="b", jobid=ident)[1]
    second = lab.submit_direct("a", "c", shares["b"], "retry.bin", shares["c"],
                               "retry.out", source="b", jobid=ident)[1]
    if first.get("id", ident) != second.get("id", ident):
        raise AssertionError("same transfer UUID did not return the original job")
    lab.wait("c", ident, "completed", timeout=20)

    # Replay after publication simulates a dropped completion acknowledgement.
    final = lab.submit_direct("a", "c", shares["b"], "retry.bin", shares["c"],
                              "retry.out", source="b", jobid=ident)[1]
    assert final["state"] == "completed" and final["completed_items"] == 1
    assert (lab.files("c","c")/"retry.out").read_bytes() == b"retry" * 8192
    assert (lab.files("c","c-write")/"same-host.out").read_bytes() == b"S" * 16384

    events = lab.run("a", "remote", lab.fp["c"], lab.addr["c"], "transfers", "events", ident)
    assert sum(event["outcome"] == "completed" for event in events["events"]) == 1
    lab.fail("b", "remote", lab.fp["c"], lab.addr["c"], "transfers", "events", ident)

    # Local-owner download from B, then a source-A upload into C. The incoming
    # upload is executed by C and follows C's route to A.
    (lab.files("b", "b") / "download.bin").write_bytes(b"D" * 16384)
    owner_id = str(uuid.uuid4())
    lab.route("a","b","b")
    lab.run("a", "transfers", "submit", shares["b"], "download.bin",
            shares["a"], "download.out", "--id", owner_id,
            "--source", lab.fp["b"])
    lab.wait("a", owner_id, "completed", timeout=20)
    (lab.files("a", "a") / "upload.bin").write_bytes(b"upload" * 4096)
    lab.run("a", "shares", "grant", shares["a"], lab.fp["c"])
    lab.stop("a")
    lab.start("a")
    lab.route("c", "a", "a")
    upload_id = str(uuid.uuid4())
    lab.run("a","remote",lab.fp["c"],lab.addr["c"], "transfers", "submit", shares["a"], "upload.bin",
            shares["c"], "upload.out", "--id", upload_id,
            "--source", lab.fp["a"])
    lab.wait("c", upload_id, "completed", timeout=20)
    assert lab.run("a", "history", "inspect", owner_id)["job"]["direction"] == "download"
    assert lab.run("c", "history", "inspect", upload_id)["job"]["direction"] == "upload"

    assert (lab.files("a","a")/"download.out").read_bytes() == b"D" * 16384
    assert (lab.files("c","c")/"upload.out").read_bytes() == b"upload" * 4096
    # A live write grant alone must not permit management of another actor's jobs.
    lab.run("c","shares","grant",shares["c"],lab.fp["b"],"--write")
    def control(actor,*args):
        return lab.run(actor,"remote",lab.fp["c"],lab.addr["c"],"transfers",*args)
    assert control("b","history") == []
    lab.fail("b","remote",lab.fp["c"],lab.addr["c"],"transfers","items",upload_id)
    lab.fail("a","remote",lab.fp["c"],lab.addr["c"],"transfers","traffic")
    lab.fail("a","remote",lab.fp["c"],lab.addr["c"],"transfers","route",lab.fp["b"],lab.addr["b"])
    lab.fail("a","remote",lab.fp["c"],lab.addr["c"],"transfers","submit",
             shares["b"],"payload.bin",shares["c"],"../escape","--source",lab.fp["b"])

    # B restart with a partial file: retain its durable prefix and auto-recover
    # after refreshing C's route to B's new listener address.
    (lab.files("b", "b") / "restart.bin").write_bytes(b"R" * (4 * 1024 * 1024))
    restart_id, _ = lab.submit_direct("a", "c", shares["b"], "restart.bin",
                                      shares["c"], "restart.out", source="b",
                                      rate=2 * 1024 * 1024, checkpoint_kib=256)
    _wait_checkpoint(lab, "c", restart_id, 128 * 1024, 10)
    lab.stop("b", kill=True)
    lab.wait("c", restart_id, "waiting_network", timeout=10)
    lab.start("b")
    lab.route("c", "b", "b")
    lab.wait("c", restart_id, "completed", timeout=30)
    if (lab.files("c", "c") / "restart.out").read_bytes() != b"R" * (4 * 1024 * 1024):
        raise AssertionError("B restart did not preserve and finish the exact destination bytes")

    # Kill/restart C itself. Its local transfer catalog and verified prefix
    # must remain available when its listener comes back.
    (lab.files("b", "b") / "c-restart.bin").write_bytes(b"C" * (4 * 1024 * 1024))
    c_id, _ = lab.submit_direct("a", "c", shares["b"], "c-restart.bin",
                                shares["c"], "c-restart.out", source="b",
                                rate=2 * 1024 * 1024, checkpoint_kib=256)
    _wait_checkpoint(lab, "c", c_id, 256 * 1024, 10)
    lab.stop("c", kill=True)
    lab.start("c")
    lab.wait("c", c_id, "completed", timeout=30)
    if (lab.files("c", "c") / "c-restart.out").read_bytes() != b"C" * (4 * 1024 * 1024):
        raise AssertionError("C restart did not preserve and finish the exact destination bytes")

    # Remote controls with durable request IDs, then both endpoints killed.
    both, _ = lab.submit_direct("a","c",shares["b"],"restart.bin",shares["c"],
                                "both.out",source="b",rate=2097152,checkpoint_kib=256)
    _wait_checkpoint(lab,"c",both,262144,10)
    request = str(uuid.uuid4())
    control("a","pause",both,"--request-id",request)
    saved = lab.wait("c",both,"paused")
    assert 0 < saved["checkpointed"] < 4*1024*1024
    lab.fail("b","remote",lab.fp["c"],lab.addr["c"],"transfers","resume",both)
    lab.fail("b","remote",lab.fp["c"],lab.addr["c"],"transfers","cancel",both)
    lab.stop("c",kill=True)
    lab.stop("b",kill=True)
    lab.start("b")
    lab.start("c")
    lab.route("c","b","b")
    assert control("a","inspect",both)["state"] == "paused"
    control("a","resume",both)
    assert control("a","pause",both,"--request-id",request)["state"] != "paused"
    _wait_checkpoint(lab,"c",both,saved["checkpointed"]+1,10)
    lab.stop("c",kill=True)
    lab.stop("b",kill=True)
    lab.start("b")
    lab.start("c")
    lab.route("c","b","b")
    recovered = lab.wait("c",both,"completed")
    assert recovered["verified"] == 4194304 and recovered["attempts"] >= 3
    assert (lab.files("c","c")/"both.out").read_bytes() == b"R" * 4194304
    cancelled,_ = lab.submit_direct("a","c",shares["b"],"restart.bin",shares["c"],
                                "cancel.out",source="b",rate=2097152,checkpoint_kib=256)
    _wait_checkpoint(lab,"c",cancelled,262144,10)
    control("a","cancel",cancelled)
    lab.wait("c",cancelled,"cancelled")
    assert not (lab.files("c","c")/"cancel.out").exists()
    # C read-only destination is rejected, even though A can read the share.
    ro_dest = lab.read_share("c", "ro-dest")
    lab.run("c", "shares", "grant", ro_dest, lab.fp["a"])
    lab.fail("a", "remote", lab.fp["c"], lab.addr["c"], "transfers", "submit",
             ro_dest, "hello.txt", ro_dest, "denied-destination.out",
             "--id", str(uuid.uuid4()))

    # B's source authorization is distinct from A's caller access. These
    # accepted jobs become waiting_authorization and remain unpublished.
    private_share = lab.read_share("b", "private")
    lab.run("b", "shares", "grant", private_share, lab.fp["c"])
    (lab.files("b", "private") / "private.bin").write_bytes(b"P" * (4 * 1024 * 1024))
    private_id, _ = lab.submit_direct("a", "c", private_share, "private.bin",
                                      shares["c"], "private.out", source="b",
                                      rate=2 * 1024 * 1024, checkpoint_kib=256)
    lab.wait("c", private_id, "waiting_authorization", timeout=10)
    if (lab.files("c", "c") / "private.out").exists():
        raise AssertionError("unauthorized source was published")

    no_c_grant = lab.read_share("b", "no-c-grant")
    lab.run("b", "shares", "grant", no_c_grant, lab.fp["a"])
    (lab.files("b", "no-c-grant") / "ungranted.bin").write_bytes(b"N" * (4 * 1024 * 1024))
    ungranted_id, _ = lab.submit_direct("a", "c", no_c_grant, "ungranted.bin",
                                        shares["c"], "ungranted.out", source="b",
                                        rate=2 * 1024 * 1024, checkpoint_kib=256)
    lab.wait("c", ungranted_id, "waiting_authorization", timeout=10)
    if (lab.files("c", "c") / "ungranted.out").exists():
        raise AssertionError("B read grant to A was incorrectly treated as C access")

    # C downgrading A's destination write grant during an active transfer
    # invalidates publication after the current checkpoint.
    (lab.files("b", "b") / "revoke.bin").write_bytes(b"V" * (4 * 1024 * 1024))
    revoke_id, _ = lab.submit_direct("a", "c", shares["b"], "revoke.bin",
                                     shares["c"], "revoked.out", source="b",
                                     rate=2 * 1024 * 1024, checkpoint_kib=256)
    _wait_checkpoint(lab, "c", revoke_id, 256 * 1024, 10)
    lab.run("c", "shares", "grant", shares["c"], lab.fp["a"])
    lab.wait("c", revoke_id, "waiting_authorization", timeout=10)
    lab.fail("a", "remote", lab.fp["c"], lab.addr["c"], "transfers", "events", ident)
    if (lab.files("c", "c") / "revoked.out").exists():
        raise AssertionError("revoked transfer published a destination")

    # A peer that did not submit the job cannot inspect or control it.
    foreign = lab.fail("b", "remote", lab.fp["c"], lab.addr["c"],
                       "transfers", "inspect", upload_id)
    lab.fail("b", "remote", lab.fp["c"], lab.addr["c"],
             "transfers", "pause", upload_id)
    if not foreign:
        raise AssertionError("unrelated peer unexpectedly inspected a transfer")
    # Revoke the actual B-C pairing on the source mid-file. C no longer
    # receives authorized ranges, even if an existing session remains open.
    peer_id=str(uuid.uuid4())
    lab.run("c","transfers","submit",shares["b"],"restart.bin",shares["c"],"peer.out",
            "--source",lab.fp["b"],"--id",peer_id,"--checkpoint-kib",256,"--rate",1048576)
    _wait_checkpoint(lab,"c",peer_id,262144,10)
    lab.run("b","peers","revoke",lab.fp["c"])
    lab.wait("c",peer_id,"waiting_authorization",timeout=10)
    assert not (lab.files("c","c")/"peer.out").exists()
    print(json.dumps({"both_restart":True, "peer_revocation":True, "controls":True,"extended": "passed", "idempotent_retry": True,
                      "owner_download": True, "upload": True,
                      "denial": True, "node_restarts": True,
                      "source_grant_isolation": True, "destination_downgrade": True,
                      "same_host_optimization": True,
                      "revocation_wait": True,
                      "foreign_inspection_denied": True}, separators=(",", ":")))


def _wait_checkpoint(lab, profile, jobid, at_least, timeout):
    deadline = time.monotonic() + timeout
    info = None
    while time.monotonic() < deadline:
        info = lab.run(profile, "transfers", "inspect", jobid)
        if info.get("checkpointed", 0) >= at_least:
            return info
        time.sleep(0.1)
    raise TimeoutError(f"transfer {jobid} did not reach checkpoint {at_least}; last={info!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path,
                        default=Path(__file__).resolve().parents[1] / "target/release/orbit")
    parser.add_argument("--extended", action="store_true",
                        help="also run the extended failure and ownership scenarios")
    args = parser.parse_args()
    if not args.binary.is_file():
        parser.error(f"binary not found: {args.binary}")
    _loopback_capacity()
    walkthrough(args.binary, args.extended)


if __name__ == "__main__":
    main()
