#!/usr/bin/env python3
"""Verify selected paths under small and wide native Project descriptors on loopback S3."""
import argparse
import csv
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute = (helpers[k] for k in ("argv", "digest", "execute"))


def timed(helper, command):
    start = time.perf_counter_ns()
    proc = subprocess.run([helper, *command], capture_output=True, text=True)
    elapsed = time.perf_counter_ns() - start
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    usage, = [line.split(":")[1:] for line in proc.stderr.splitlines()
              if line.startswith("ravel-holdout-usage:")]
    return json.loads(proc.stdout), elapsed, float(usage[1]), int(usage[0])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--wide", type=int, default=32768)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--direct", type=Path)
    args = parser.parse_args()
    if args.rounds < 6 or args.wide not in (8192, 32768):
        parser.error("requires at least six pairs and an 8192- or 32768-path holdout")
    baseline, candidate, scratch = (getattr(args, name).resolve()
                                    for name in ("baseline", "candidate", "scratch"))
    endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
    if urllib.parse.urlsplit(endpoint).hostname not in ("127.0.0.1", "::1", "localhost"):
        parser.error("requires a disposable loopback provider")
    print("baseline", digest(baseline), "candidate", digest(candidate),
          *(("direct", digest(args.direct.resolve())) if args.direct else ()), file=sys.stderr)
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("paths", "descriptor_bytes", "objects_bytes", "pair", "arm",
                   "elapsed_ns", "cpu_s", "peak_rss_kib", "sha256"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-wide-descriptor-") as temp:
        root = Path(temp)
        helper = root / "child-usage"
        subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-o", helper,
                        Path(__file__).with_name("s3-holdout-child-usage.c")], check=True)
        print("RSS helper", digest(helper), file=sys.stderr)
        for count in (64, args.wide):
            repo, project = root / "source", root / "project"
            repo.mkdir()
            project.mkdir()
            setup = ("remote", "s3", "--endpoint", endpoint, "--bucket",
                     os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", f"ravel-wide/{uuid.uuid4()}")
            def old(where, *command):
                return execute(argv(baseline, where, *command))
            old(repo, "init")
            (repo / "data").mkdir()
            for index in range(count):
                (repo / "data" / f"{index:06d}.txt").write_bytes(f"distinct record {index}\n".encode())
            name = f"data/{count - 1:06d}.txt"
            selected = digest(repo / name)
            subprocess.run(argv(baseline, repo, "add", "--recursive", "data"),
                           stdout=subprocess.DEVNULL, check=True)
            old(repo, "commit", "-m", "Distinct descriptor rows", "--author-name", "Fixture",
                "--author-email", "fixture@example.test")
            old(project, "project", "init", "wide-descriptor-holdout")
            old(project, "project", "component", "add", "source", "--repo", repo, "--mount", "source")
            snapshot = old(project, "project", "snapshot", "create")["snapshot"]["id"]
            old(repo, *setup, "init")
            remote = old(project, *setup, "project-push", "--from", snapshot)["project_transfer"]
            assert remote["snapshot"] == snapshot
            shutil.rmtree(project)
            shutil.rmtree(repo)
            for pair in range(args.rounds):
                variants = [("buffered", baseline), ("bounded", candidate)]
                if args.direct:
                    variants.insert(1, ("direct", args.direct.resolve()))
                offset = pair % len(variants)
                variants = variants[offset:] + variants[:offset]
                if pair % 2:
                    variants.reverse()
                expected = None
                for arm, exe in variants:
                    dest = root / "fresh"
                    receipt, ns, cpu, rss = timed(helper, argv(
                        exe, root, *setup, "project-export-paths", "--project", remote["project"],
                        "--component", "source", "--select", name, "--into", dest))
                    descriptor = receipt["transferred_descriptor_bytes"]
                    native = receipt["transferred_object_bytes"]
                    assert (descriptor >= 4 << 20) == (count == 32768), receipt
                    assert expected is None or receipt == expected, receipt
                    expected = receipt
                    assert [p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file()] == [name]
                    assert digest(dest / name) == selected
                    rows.writerow((count, descriptor, native, pair + 1, arm, ns, cpu, rss, selected))
                    sys.stdout.flush()
                    shutil.rmtree(dest)


if __name__ == "__main__":
    main()
