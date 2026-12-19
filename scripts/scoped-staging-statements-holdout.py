#!/usr/bin/env python3
"""Matched cold/warm index passes for a large scoped reconcile of retained Blobs."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute = (helpers[k] for k in ("argv", "digest", "execute"))
timed = runpy.run_path(str(Path(__file__).with_name("s3-wide-descriptor-holdout.py")))["timed"]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("stock", "candidate", "scratch"):
        p.add_argument(name, type=Path)
    p.add_argument("--rounds", type=int, default=6)
    p.add_argument("--paths", type=int, default=8192)
    args = p.parse_args()
    if args.rounds < 6 or args.paths not in (128, 8192):
        p.error("requires at least six pairs and an approved scope size")
    stock, new, scratch = (getattr(args, name).resolve() for name in ("stock", "candidate", "scratch"))
    print("stock", digest(stock), "candidate", digest(new), file=sys.stderr)
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("scope", "case", "pair", "arm", "elapsed_ns", "cpu_s", "peak_rss_kib",
                   "staged", "removed", "receipt_sha256"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-stage-statements-") as work:
        root = Path(work)
        helper = root / "usage"
        subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-o", helper,
                        Path(__file__).with_name("s3-holdout-child-usage.c")], check=True)
        repo = root / "repo"
        repo.mkdir()
        execute(argv(stock, repo, "init"))
        group = repo / "batch"
        group.mkdir()
        files = [group / f"record-{i:05}" for i in range(args.paths)]
        for i, path in enumerate(files):
            path.write_bytes(f"original data {i:05}\n".encode())
        execute(argv(stock, repo, "add", "--recursive", "batch"))
        execute(argv(stock, repo, "commit", "-m", "Exact initial index fixture",
                     "--author-name", "Fixture", "--author-email", "fixture@example.test"))
        for i, path in enumerate(files):
            if i % 2 == 0:
                path.unlink()
            else:
                path.write_bytes(f"edited data {i:05}\n".encode())
        for i in range(args.paths // 16):
            path = group / f"new-{i:05}"
            path.write_bytes(f"new data {i:05}\n".encode())
            files.append(path)
        scope = ("add", "--recursive", "--include-deletions", "batch")
        # Put all of the new payloads in the pool before either timing arm.
        exact = execute(argv(stock, repo, *scope))
        warm_exact = execute(argv(stock, repo, *scope))
        assert warm_exact["staged"] == exact["staged"] and warm_exact["removed"] == []
        clear = ("unstage", *(p.relative_to(repo).as_posix() for p in files))
        for case in ("empty-index", "already-staged"):
            reference = exact if case == "empty-index" else warm_exact
            expected = hashlib.sha256(json.dumps(reference, sort_keys=True).encode()).hexdigest()
            for pair in range(args.rounds):
                variants = (("stock", stock), ("candidate", new))
                for arm, exe in variants if pair % 2 == 0 else variants[::-1]:
                    if case == "empty-index":
                        execute(argv(stock, repo, *clear))
                    else:
                        assert execute(argv(stock, repo, *scope)) == warm_exact
                    result, elapsed, cpu, rss = timed(helper, argv(exe, repo, *scope))
                    assert result == reference
                    rows.writerow((args.paths, case, pair + 1, arm, elapsed, cpu, rss,
                                   len(result["staged"]), len(result["removed"]), expected))
                    sys.stdout.flush()
        execute(argv(stock, repo, "verify", "--deep"))


if __name__ == "__main__":
    main()
