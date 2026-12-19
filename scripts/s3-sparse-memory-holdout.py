#!/usr/bin/env python3
"""Paired process RSS receipts for raw selected exports from a local RustFS fixture."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute, timed = (helpers[k] for k in ("argv", "digest", "execute", "timed"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six rotated pairs required")
    baseline, candidate, scratch = (getattr(args, n).resolve()
                                    for n in ("baseline", "candidate", "scratch"))
    endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
    if urllib.parse.urlsplit(endpoint).hostname not in ("127.0.0.1", "::1", "localhost"):
        parser.error("requires a disposable loopback provider")
    print("baseline", digest(baseline), "candidate", digest(candidate),
          "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch],
                                                text=True).strip(), file=sys.stderr)
    setup = ("remote", "s3", "--endpoint", endpoint, "--bucket",
             os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", f"ravel-export-holdout/{uuid.uuid4()}")
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("scope", "size", "pair", "variant", "elapsed_ns", "cpu_s",
                   "peak_rss_kib", "logical_bytes", "sha256"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-raw-export-") as temp:
        root = Path(temp)
        repo, project = root / "source", root / "project"
        repo.mkdir()
        project.mkdir()

        def old(where, *command):
            return execute(argv(baseline, where, *command))

        old(repo, "init")
        sizes = (16 << 10, 12 << 20, 63 << 20)
        checks = {}
        for size in sizes:
            path = repo / f"raw-{size}"
            with path.open("wb") as output:
                left = size
                count = 0
                while left:
                    n = min(left, 1 << 20)
                    output.write(hashlib.shake_256(f"exact {size}/{count}".encode()).digest(n))
                    left -= n
                    count += 1
            checks[size] = digest(path)
        old(repo, "add", *(f"raw-{n}" for n in sizes))
        old(repo, "commit", "-m", "Raw selectable fixture", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
        old(project, "project", "init", "raw-export-holdout")
        old(project, "project", "component", "add", "source", "--repo", repo, "--mount", "source")
        snapshot = old(project, "project", "snapshot", "create")["snapshot"]["id"]
        old(repo, *setup, "init")
        published = old(project, *setup, "project-push", "--from", snapshot)["project_transfer"]
        assert published["snapshot"] == snapshot
        old(repo, *setup, "push")
        shutil.rmtree(project)
        shutil.rmtree(repo)
        for scope in ("repository", "project"):
            for size in sizes:
                filename = f"raw-{size}"
                mode = ("export-paths",) if scope == "repository" else (
                    "project-export-paths", "--project", published["project"], "--component", "source")
                for pair in range(args.rounds):
                    variants = (("buffered", baseline), ("streamed", candidate))
                    expected = None
                    for variant, exe in variants if pair % 2 == 0 else variants[::-1]:
                        dest = root / "fresh"
                        receipt, ns, cpu, rss = timed(argv(exe, root, *setup, *mode,
                                                            "--select", filename, "--into", dest))
                        native = receipt.get("native_bytes_read") or receipt["transferred_object_bytes"]
                        assert size < native < size + 4096, receipt
                        if expected is not None:
                            assert receipt == expected
                        expected = receipt
                        assert list(dest.iterdir()) == [dest / filename]
                        observed = digest(dest / filename)
                        assert observed == checks[size]
                        rows.writerow((scope, size, pair + 1, variant, ns, cpu, rss, native, observed))
                        sys.stdout.flush()
                        shutil.rmtree(dest)


if __name__ == "__main__":
    main()
