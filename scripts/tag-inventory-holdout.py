#!/usr/bin/env python3
"""Measure scoped tag reads against exact full-list filtering in a disposable copy."""

import argparse
import csv
import json
import shutil
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("ravel", type=Path)
    p.add_argument("native_fixture", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--pairs", type=int, default=8)
    p.add_argument("--refs", type=int, default=4096)
    p.add_argument("--csv", type=Path, required=True)
    args = p.parse_args()
    if not 1 <= args.pairs <= 32 or not 512 <= args.refs <= 16384:
        p.error("choose 1–32 pairs and 512–16,384 tag refs")

    with tempfile.TemporaryDirectory(prefix="ravel-tag-holdout-", dir=args.scratch) as tmp:
        root = Path(tmp) / "native"
        fixture = args.native_fixture.resolve(strict=True)
        # Copy an ordinary disposable standalone repository; require the copy to
        # open successfully before writing fixture refs.
        shutil.copytree(fixture, root, symlinks=True)
        if (root / ".ravel").is_symlink():
            p.error("need an ordinary private metadata directory")

        def run(*words):
            start = time.perf_counter_ns()
            out = subprocess.run(
                [str(args.ravel.resolve()), "--json", "--at", str(root), *words],
                check=True, capture_output=True,
            ).stdout
            return json.loads(out), time.perf_counter_ns() - start, len(out)

        commits, _, _ = run("log", "--limit", "400")
        ids = [bytes.fromhex(row["id"]) for row in commits["commits"]]
        if len(ids) < 10:
            p.error("the fixture must have at least 10 native commits")
        db_path = root / ".ravel/state.sqlite"
        if not db_path.is_file() or db_path.is_symlink():
            p.error("need an ordinary private fixture database")

        prefix = "tag-inventory-holdout/"
        names = [f"{prefix}{n:05d}" for n in range(args.refs)]
        with sqlite3.connect(db_path) as db:
            db.executemany(
                "INSERT INTO refs(namespace,name,object_id) VALUES ('tag',?,?)",
                ((name, ids[n % len(ids)]) for n, name in enumerate(names)),
            )

        selected = names[-26]
        assertions, _, _ = run("tag")
        tag_rows = assertions["tags"]
        start_idx = next(i for i, row in enumerate(tag_rows) if row["name"] == selected)
        expected = tag_rows[start_idx + 1:start_idx + 25]
        assert expected and expected[0]["name"] == names[-25]
        assert expected[-1]["name"] == names[-2]
        with args.csv.open("w", newline="") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(("pair", "position", "mode", "commits", "tag_refs", "wall_ns", "json_bytes"))
            cohorts = (
                ("complete_filter", ("tag",)),
                ("late_page", ("tag", "--limit", "24", "--after", selected)),
                ("exact_tag", ("tag", "--show", names[-1])),
            )
            for i in range(args.pairs):
                for position, variant in enumerate(cohorts if i % 2 == 0 else reversed(cohorts)):
                    mode, words = variant
                    result, ns, size = run(*words)
                    if mode == "complete_filter":
                        assert result["tags"] == tag_rows
                    elif mode == "late_page":
                        assert result["tags"] == expected and result["next_after"] == names[-2]
                    else:
                        record = next(row for row in tag_rows if row["name"] == names[-1])
                        assert result["tags"] == [record]
                    writer.writerow((i + 1, position + 1, mode, len(ids), len(names), ns, size))


if __name__ == "__main__":
    main()
