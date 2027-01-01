#!/usr/bin/env python3
"""Run the bounded catalog transfer matrix and summarize its JSONL samples."""
import argparse
import json
from pathlib import Path
import statistics
import subprocess
import sys

CASES = {
    "small100": ("download", 100, 1, 3),
    "small1000": ("download", 1000, 1, 3),
    "small10000": ("download", 10000, 1, 1),
    "local64": ("local", 1, 64 * 1024, 3),
    "download64": ("download", 1, 64 * 1024, 3),
    "upload64": ("upload", 1, 64 * 1024, 3),
    "direct64": ("direct", 1, 64 * 1024, 3),
    "download256": ("download", 1, 256 * 1024, 1),
    "download1024": ("download", 1, 1024 * 1024, 1),
}


def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def summarize(case, rows):
    samples = [r for r in rows if r.get("kind") == "sample"]
    records = [p for r in rows if r.get("kind") == "profile" for p in r["records"]]
    def owner(sample):
        return [p for p in records if p.get("node") == "c" and p.get("job") == sample.get("job") and p.get("record_type") == "ORBIT_PROFILE"]
    def spans(sample):
        combined = {}
        for record in owner(sample):
            for name, data in record.get("spans", {}).items():
                entry = combined.setdefault(name, {"calls": 0, "us": 0})
                entry["calls"] += data.get("calls", 0)
                entry["us"] += data.get("us", 0)
        return combined
    def metric(sample, names, field="calls", missing_zero=True):
        if not owner(sample):
            return None
        found = [v[field] for k, v in spans(sample).items() if names(k)]
        return sum(found) if found else (0 if missing_zero else None)
    def med(fn):
        return median([fn(s) for s in samples])
    if not samples or not all(s.get("verified_sha256") and owner(s) for s in samples):
        raise ValueError("expected verified samples and destination worker profiles")
    peaks = [s["rss_peak_bytes"]["c"] for s in samples if s.get("rss_peak_bytes", {}).get("c") is not None]
    wall = [s["wall_seconds"] for s in samples]
    return {
        "case": case, "samples": len(samples),
        "wall_seconds": {"median": median(wall), "min": min(wall), "max": max(wall)},
        "files_per_second_median": med(lambda s: s["files_per_second"]),
        "mib_per_second_median": med(lambda s: s["mib_per_second"]),
        "engine_elapsed_us_median": med(lambda s: sum(p["elapsed_us"] for p in owner(s)) if owner(s) else None),
        "c_peak_rss_bytes_max": max(peaks, default=None),
        "c_catalog_growth_bytes_total": {
            k: sum(s["catalog_bytes"]["growth"][k] for s in samples)
            for k in ("main", "wal", "shm", "journal")
        },
        "c_peak_rss_bytes_median": med(lambda s: s.get("rss_peak_bytes", {}).get("c")),
        "c_cpu_percent_one_core_median": med(lambda s: s.get("cpu_percent_one_core", {}).get("c")),
        "owner_commit_calls_median": med(lambda s: metric(s, lambda n: n.endswith("_commit"))),
        "owner_writer_transactions": med(lambda s: metric(s, lambda n: n == "writer_lock")),
        "owner_sync_calls_median": med(lambda s: metric(s, lambda n: n in ("file_sync", "group_file_sync", "dir_sync"))),
        "verify_read_calls_median": med(lambda s: metric(s, lambda n: n == "verify_read")),
        "group_helper_read_calls_median": med(lambda s: metric(s, lambda n: n.startswith("group_") and "read" in n, missing_zero=False)),
        "catalog_finish_us_median": med(lambda s: metric(s, lambda n: n == "catalog_finish", "us", False)),
        "c_catalog_growth_bytes_median": {k: med(lambda s: s.get("catalog_bytes", {}).get("growth", {}).get(k)) for k in ("main", "wal", "shm", "journal")},
        "notes": "Owner counters are instrumented spans only; CPU and RSS are sampled. SQLite growth is a signed size difference, not bytes written. Missing instrumentation is null.",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--case", choices=CASES, action="append", help="case to run; repeat to select several (default: all)")
    parser.add_argument("--repeat", type=int, help="override repetitions for each selected case")
    args = parser.parse_args()
    if args.repeat is not None and args.repeat < 1:
        parser.error("--repeat must be positive")
    binary = args.binary.resolve()
    if not binary.is_file():
        parser.error(f"binary not found: {binary}")
    args.output.mkdir(parents=True, exist_ok=False)
    summaries = []
    for case in args.case or CASES:
        mode, count, size, repeat = CASES[case]
        path = args.output / f"{case}.jsonl"
        command = [sys.executable, "-B", str(Path(__file__).with_name("perf_suite.py")), "--binary", str(binary),
                   "--mode", mode, "--count", str(count), "--size-kib", str(size), "--repeat", str(args.repeat or repeat)]
        print(f"Running {case}; raw samples: {path}", file=sys.stderr, flush=True)
        with path.open("x", encoding="utf-8") as out:
            subprocess.run(command, stdout=out, check=True)
        with path.open(encoding="utf-8") as raw:
            rows = [json.loads(line) for line in raw if line.strip()]
        summary = summarize(case, rows)
        summaries.append(summary)
        print(json.dumps(summary, separators=(",", ":")), flush=True)
        (args.output / "summary.json").write_text(json.dumps(summaries, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
