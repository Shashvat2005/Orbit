#!/usr/bin/env python3
"""Exercise public catalog commands against generated, disposable local data."""
import argparse
import datetime
import json
from pathlib import Path
from three_nodes import Lab


def run(binary):
    with Lab(binary) as lab:
        lab.init("c")
        a, b = lab.share("c", "source"), lab.share("c", "target")
        source = lab.files("c", "source") / "tree"
        source.mkdir()
        for i in range(300):
            (source / f"{i:04d}.bin").write_bytes(bytes([i % 3]) * 1024)

        def orbit(*args):
            return lab.run("c", *args)

        cancelled = orbit("transfers", "submit", a, "tree", b, "unused")["id"]
        orbit("transfers", "cancel", cancelled)
        assert orbit("history", "inspect", cancelled)["job"]["state"] == "cancelled"
        assert orbit("catalog", "stats")["known_locations"] == 0
        job = orbit("transfers", "submit", a, "tree", b, "out")["id"]
        lab.start("c")
        lab.wait("c", job, "running")
        partial = []
        for _ in range(50):
            stats = orbit("catalog", "stats", "--share", b)
            if 0 < stats["known_locations"] < 300:
                partial.append(stats["known_locations"])
                assert stats["logical_bytes"] == partial[-1] * 1024
            if stats["known_locations"] == 300:
                break
            orbit("catalog", "duplicates", "--limit", 1)
        assert partial, "no concurrent observation of a partial tree"
        lab.wait("c", job, "completed")
        lab.stop("c")
        summary = orbit("history", "inspect", job)["job"]
        assert summary["items"] == summary["completed"] == 301
        assert summary["written"] == 300 * 1024
        orbit("device", "rename", "renamed")
        assert summary == orbit("history", "inspect", job)["job"]
        day = datetime.datetime.fromtimestamp(summary["created_at"], datetime.timezone.utc).date()
        assert orbit("history", "list", "--date", day, "--status", "completed")["jobs"] == [summary]
        lab.fail("c", "history", "list", "--date", "2027-02-29")
        page, seen = 0, set()
        while page is not None:
            data = orbit("history", "search", "--job", job, "--extension", ".bin",
                         "--offset", page, "--limit", 47, "--order", "asc")
            for item in data["items"]:
                assert item["item_id"] not in seen and item["digest"]
                seen.add(item["item_id"])
            page = data["next_offset"]
        assert len(seen) == 300
        found = orbit("catalog", "lookup", "--file", a, "tree/0000.bin", "--limit", 1)
        digest = found["digest"]
        match = found["locations"][0]
        assert orbit("catalog", "lookup", "--item", match["item_id"])["digest"] == digest
        assert orbit("catalog", "locate", digest, "--share", a)["locations"] == []
        lab.fail("c", "catalog", "lookup", "--item", match["item_id"], "--share", a)
        lab.fail("c", "catalog", "inspect", match["location_id"], "--share", a)
        assert orbit("catalog", "stats", "--share", a)["known_locations"] == 0
        assert orbit("catalog", "inspect", match["location_id"], "--live")["file_state"] == "metadata_matches"
        assert orbit("catalog", "verify", match["location_id"])["outcomes"] == {"verified": 1}
        assert orbit("catalog", "verify", "--digest", digest)["checked"] == 100
        checked = orbit("catalog", "verify", "--share", b)
        assert checked["outcomes"] == {"verified": 300} and checked["truncated"]
        assert len(checked["details"]) == 100
        assert orbit("catalog", "stats")["pending_verification"] == 0
        groups = orbit("catalog", "duplicates")["groups"]
        assert len(groups) == 3 and all(x["verified_locations"] == 100 for x in groups)
        print(json.dumps(dict(concurrent=True, history=301, verified=300, groups=3, isolation=True)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/orbit"))
    run(parser.parse_args().binary)
