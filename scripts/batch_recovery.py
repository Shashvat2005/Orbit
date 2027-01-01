#!/usr/bin/env python3
"""Generated, loopback-only grouped small-file recovery lab for Phase 3P."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import select
import sqlite3
from contextlib import closing
import time
import uuid

from three_nodes import Lab
from perf_suite import count_fds


COUNT = 70
SIZE = 1024
TOTAL = COUNT * SIZE
BOUNDARIES = ("prepared", "intent", "renamed", "synced")


def payload(index: int) -> bytes:
    seed = index + 19
    return bytes((seed * 31 + n * 17) % 251 for n in range(SIZE))


def make_source(lab: Lab, slot: str) -> dict[str, bytes]:
    root = lab.files("b", "b") / slot
    root.mkdir()
    files = {f"item-{i:03}.bin": payload(i) for i in range(COUNT)}
    for name, data in files.items():
        (root / name).write_bytes(data)
    return files


def tree(path: Path) -> dict[str, bytes]:
    if not path.is_dir():
        return {}
    return {p.relative_to(path).as_posix(): p.read_bytes()
            for p in sorted(path.rglob("*")) if p.is_file()}


def check_publications(lab, jobid, expected):
    # Only inspect C's generated database. No catalog query goes over the wire.
    db = lab.home / ".orbit-dev" / "profiles" / "c" / "catalog.sqlite3"
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        count, valid = conn.execute("""
            SELECT count(*), coalesce(sum(i.state='completed' AND i.directory=0
                AND c.size=i.size AND hex(c.digest)=upper(i.digest)
                AND l.relative_path=CAST(i.dst AS BLOB) AND l.volume_id=s.volume),0)
            FROM catalog_publications p JOIN transfer_items i ON i.id=p.item_id
            JOIN jobs j ON j.id=i.job JOIN shares s ON s.id=j.destination
            JOIN content_objects c ON c.id=p.content_id
            JOIN catalog_locations l ON l.id=p.location_id WHERE i.job=?
        """, (jobid,)).fetchone()
        successes = conn.execute("""
            SELECT count(*) FROM history_events e JOIN transfer_items i ON e.item_id=i.id
            WHERE e.job_id=? AND e.outcome='completed' AND i.directory=0
        """, (jobid,)).fetchone()[0]
    if successes != expected:
        raise AssertionError("history disagrees with successful publication count")
    if count != expected or valid != expected:
        raise AssertionError("wrong publication count, digest, location or state")


def assert_complete(lab: Lab, jobid: str, dest: Path, expected: dict[str, bytes]):
    done = lab.wait("c", jobid, "completed", timeout=35)
    actual = tree(dest)
    if actual != expected or done.get("verified") != TOTAL:
        raise AssertionError(f"recovery mismatch: files={len(actual)}, verified={done.get('verified')}")
    if len(actual) != COUNT:
        raise AssertionError(f"unexpected duplicate or missing entries: {len(actual)}")
    check_publications(lab, jobid, COUNT)
    return done


def held_transfer(lab: Lab, shares: dict[str, str], slot: str, dest_name: str,
                  boundary: str, source_path: str | None = None):
    # This environment switch is consumed only by the C test-store worker.
    if "c" in lab.nodes:
        lab.stop("c", kill=True)
    lab.env["ORBIT_TEST_BATCH_HOLD"] = boundary
    lab.start("c")
    lab.env.pop("ORBIT_TEST_BATCH_HOLD", None)
    proc = lab.nodes["c"]
    if proc.stderr is None:
        raise RuntimeError("C node has no stderr pipe")
    before = count_fds(proc.pid) if boundary == "prepared" else None
    jobid, _ = lab.submit_direct("a", "c", shares["b"], source_path or slot,
                                 shares["c"], dest_name, source="b")
    deadline = time.monotonic() + 15
    while True:
        remaining = deadline - time.monotonic()
        ready, _, _ = select.select([proc.stderr], [], [], max(0, remaining))
        if not ready:
            raise TimeoutError(f"C did not emit ORBIT_HOLD {boundary} within 15 seconds")
        marker = proc.stderr.readline().strip()
        if f"ORBIT_HOLD {boundary}" in marker:
            break
        if proc.poll() is not None:
            raise RuntimeError(f"C exited before hold marker: {marker!r}")
    if before is not None:
        held = count_fds(proc.pid)
        # One slot per stage, plus session and transient catalog handles.
        if held is not None and held > before + 32 + 12:
            raise AssertionError(f"unbounded descriptor growth {before} -> {held}")
    return jobid


def complete_kill_case(lab, shares, slot, files, boundary):
    name = f"recovered-{boundary}"
    jobid = held_transfer(lab, shares, slot, name, boundary)
    lab.stop("c", kill=True)  # Actual process SIGKILL after the C worker marker.
    check_publications(lab, jobid, 0)
    lab.start("c")
    lab.route("c", "b", "b")
    done = assert_complete(lab, jobid, lab.files("c", "c") / name, files)
    history = lab.run("c", "history", "inspect", jobid, "--limit", 100)
    if not any(event["kind"] == "interrupted" for event in history["events"]):
        raise AssertionError("missing interruption event")
    if done.get("attempts", 0) < 2:
        raise AssertionError("owner did not recover the interrupted job")
    if done.get("verified") != TOTAL:
        raise AssertionError("verified-byte count was not durable after restart")


def control(lab, jobid, action, *args):
    return lab.run("a", "remote", lab.fp["c"], lab.addr["c"],
                   "transfers", action, jobid, *args)


def prepared_controls(lab, shares, slot, files):
    # Pending pause must win recovery, then resume must finish the same tree.
    jobid = held_transfer(lab, shares, slot, "pause-after-restart", "prepared")
    control(lab, jobid, "pause", "--request-id", str(uuid.uuid4()))
    lab.stop("c", kill=True)
    lab.start("c")
    if lab.wait("c", jobid, "paused", timeout=15).get("state") != "paused":
        raise AssertionError("pause intent was not preserved across restart")
    lab.route("c", "b", "b")
    control(lab, jobid, "resume")
    assert_complete(lab, jobid, lab.files("c", "c") / "pause-after-restart", files)

    # Pause and cancel while scoped verification workers are active.
    for action, terminal in (("pause", "paused"), ("cancel", "cancelled")):
        name = f"active-{action}"
        jobid = held_transfer(lab, shares, slot, name, "verifying")
        control(lab, jobid, action)
        lab.wait("c", jobid, terminal, timeout=10)
        check_publications(lab, jobid, 0)
        if tree(lab.files("c", "c") / name):
            raise AssertionError("group was published after an accepted control")
        if action == "pause":
            control(lab, jobid, "cancel")
    # A separately recovered paused group can be cancelled without publication.
    jobid = held_transfer(lab, shares, slot, "cancel-after-restart", "prepared")
    control(lab, jobid, "pause", "--request-id", str(uuid.uuid4()))
    lab.stop("c", kill=True)
    lab.start("c")
    lab.wait("c", jobid, "paused", timeout=15)
    control(lab, jobid, "cancel")
    lab.wait("c", jobid, "cancelled", timeout=15)
    if tree(lab.files("c", "c") / "cancel-after-restart"):
        raise AssertionError("cancelled batch published destination entries")


def partial_edges(lab, shares, slot):
    # Mutation and a concurrent final-name claimant occur after the durable
    # intent boundary, immediately before the worker's first exclusive rename.
    for kind in ("source-mutation", "conflict"):
        name = f"partial-{kind}"
        jobid = held_transfer(lab, shares, slot, name, "intent")
        dest = lab.files("c", "c") / name
        publishing = [row for row in lab.run("c", "transfers", "items", jobid)
                      if row["state"] == "publishing"]
        name = Path(publishing[-1]["from"]).name
        source = lab.files("b", "b") / slot / name
        saved = source.read_bytes()
        if kind == "source-mutation":
            source.write_bytes(b"M" * SIZE)
        else:
            (dest / name).write_bytes(b"keep-existing-target")
        result = lab.wait("c", jobid, "partial", timeout=35)
        check_publications(lab, jobid, COUNT - 1)
        timeline = lab.run("c", "history", "inspect", jobid, "--limit", 100)
        assert timeline["job"]["failed"] == 1
        assert any(e["outcome"] == "partial" for e in timeline["events"])
        if result.get("state") != "partial":
            raise AssertionError(f"{kind} did not produce a partial job")
        if kind == "source-mutation":
            if (dest / name).exists():
                raise AssertionError("mutated source was published")
            source.write_bytes(saved)
        elif (dest / name).read_bytes() != b"keep-existing-target":
            raise AssertionError("concurrent target was replaced")


def authorization_edges(lab, shares, slot):
    # C's write grant to A and B's read grant to C are independent gates.
    source_id = shares["b"]
    name = "write-revoked"
    jobid = held_transfer(lab, shares, slot, name, "intent")
    lab.run("c", "shares", "grant", shares["c"], lab.fp["a"])
    lab.wait("c", jobid, "waiting_authorization", timeout=15)
    if tree(lab.files("c", "c") / name):
        raise AssertionError("revoked destination write grant allowed publication")

    # Restore C's write grant; then revoke B's read authority while this job
    # is held at intent. The job must wait and leave the target unpublished.
    lab.run("c", "shares", "grant", shares["c"], lab.fp["a"], "--write")
    # Re-provision a B source share with both A and C read grants.
    lab.run("b", "shares", "grant", source_id, lab.fp["c"])
    jobid = held_transfer(lab, shares, slot, "read-revoked", "intent")
    lab.run("b", "shares", "ungrant", source_id, lab.fp["c"])
    lab.wait("c", jobid, "waiting_authorization", timeout=15)
    if tree(lab.files("c", "c") / "read-revoked"):
        raise AssertionError("revoked source read grant allowed publication")


def revoke_between_frames(lab, shares, slot):
    lab.stop("b")
    lab.env["ORBIT_TEST_BATCH_HOLD"] = "sending"
    proc = lab.start("b")
    lab.env.pop("ORBIT_TEST_BATCH_HOLD")
    lab.route("c", "b", "b")
    sent = lab.run("b", "transfers", "traffic")["sent"]
    jobid, _ = lab.submit_direct("a", "c", shares["b"], slot,
                                 shares["c"], "interrupted-read", source="b")
    ready, _, _ = select.select([proc.stderr], [], [], 15)
    if not ready or proc.stderr.readline().strip() != "ORBIT_HOLD sending":
        raise AssertionError("source did not stop after the first frame")
    # Remove A's additional grant while C's authenticated stream is still live.
    lab.run("b", "shares", "ungrant", shares["b"], lab.fp["a"])
    lab.wait("c", jobid, "waiting_authorization", timeout=15)
    check_publications(lab, jobid, 0)
    if lab.run("b", "transfers", "traffic")["sent"] != sent + SIZE:
        raise AssertionError("source continued past the first frame")
    if tree(lab.files("c", "c") / "interrupted-read"):
        raise AssertionError("published a revoked group")
    lab.run("b", "shares", "grant", shares["b"], lab.fp["a"])
    lab.stop("b")
    lab.start("b")
    lab.route("c", "b", "b")


class VersionedLab(Lab):
    # A legacy provider must create its own v3 profile. Never hand an upgraded
    # catalog to a process that cannot open it.
    legacy = None

    def _cmd(self, profile, *args):
        cmd = super()._cmd(profile, *args)
        if profile == "b" and self.legacy:
            cmd[0] = str(self.legacy)
        return cmd


def old_provider(lab, shares, slot, expected):
    jobid, _ = lab.submit_direct("a", "c", shares["b"], slot, shares["c"],
                                 "compat", source="b")
    assert_complete(lab, jobid, lab.files("c", "c") / "compat", expected)
    lab.stop("b")
    lab.legacy = None
    lab.start("b")
    lab.route("c", "b", "b")


def run(binary: Path, phase3: Path | None):
    with VersionedLab(binary) as lab:
        lab.legacy = phase3.resolve() if phase3 else None
        for profile in "abc":
            lab.init(profile)
        for left, right in (("a", "b"), ("a", "c"), ("b", "c")):
            lab.pair(left, right)
        shares = {p: lab.share(p, p) for p in "abc"}
        lab.run("b", "shares", "grant", shares["b"], lab.fp["a"])
        lab.run("b", "shares", "grant", shares["b"], lab.fp["c"])
        lab.run("c", "shares", "grant", shares["c"], lab.fp["a"], "--write")
        lab.route("c", "b", "b")
        files = make_source(lab, "batch-source")

        if phase3:
            old_provider(lab, shares, "batch-source", files)
        revoke_between_frames(lab, shares, "batch-source")
        # C must be fresh for each marker so exactly one transfer is held.
        for boundary in BOUNDARIES:
            complete_kill_case(lab, shares, "batch-source", files, boundary)
        prepared_controls(lab, shares, "batch-source", files)
        partial_edges(lab, shares, "batch-source")
        authorization_edges(lab, shares, "batch-source")
        source = lab.files("b", "b") / "batch-source"
        if tree(source) != files:
            raise AssertionError("source fixture changed or lost files")
        print(json.dumps({"batch_recovery": "passed", "files": COUNT,
                          "bytes": TOTAL, "boundaries": list(BOUNDARIES),
                          "between_frames": True, "legacy_provider": bool(phase3),
                          "source_intact": True}, separators=(",", ":")))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path,
                        default=Path(__file__).resolve().parents[1] / "target/release/orbit")
    parser.add_argument("--phase3-binary", type=Path,
                        help="also exercise fallback against the unmodified Phase 3 provider")
    args = parser.parse_args()
    if not args.binary.is_file():
        parser.error(f"binary not found: {args.binary}")
    run(args.binary, args.phase3_binary)


if __name__ == "__main__":
    main()
