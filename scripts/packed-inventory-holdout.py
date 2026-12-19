#!/usr/bin/env python3
"""Qualify advisory packed inventory on a retained real-tree ext4 fixture."""
import argparse
import csv
import io
import json
from pathlib import Path
import resource
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("git_root", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("ext4_scratch", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("at least two alternating rounds are required")
    read_ids = runpy.run_path(str(Path(__file__).with_name("live-pack-holdout.py")))["blob_ids"]

    def cli(*command):
        return json.loads(subprocess.check_output([args.ravel, "--json", *command]))

    revision = "12dad155fdd850933bc377e0eae0d2fd8b607d226ec9d7ce5ebd663b5ded0f2e"
    source = subprocess.check_output(["git", "-C", str(args.git_root), "archive", revision, "src", "tests"])
    with tempfile.TemporaryDirectory(prefix="ravel-packed-survey-", dir=args.ext4_scratch) as location:
        root = Path(location)
        pool = root / "pool"
        cli("pool", "init", pool)
        for name in ["first-repo", "second-repo"]:
            repo = root / name
            repo.mkdir()
            cli("--at", repo, "init", "--pool", pool)
            with tarfile.open(fileobj=io.BytesIO(source)) as archive:
                archive.extractall(repo, filter="data")
            paths = sorted(str(path.relative_to(repo)) for directory in [repo / "src", repo / "tests"]
                           for path in directory.rglob("*") if path.is_file() and not path.is_symlink())
            cli("--at", repo, "add", *paths)
            cli("--at", repo, "commit", "-m", name, "--author-name", "Survey Fixture",
                "--author-email", "survey@example.test")

        repo = root / "first-repo"
        all_blobs = root / "all.pack"
        duplicate = root / "subset.pack"
        cli("--at", repo, "pack", "from-revision", "--into", all_blobs)
        ids = read_ids(all_blobs)
        removed = ids[:16]
        assert len(removed) == 16
        cli("--at", repo, "pack", "create", "--into", duplicate, *removed)
        cli("--at", repo, "pack", "attach", all_blobs)
        cli("--at", repo, "pack", "attach", duplicate)

        # Only disposable retained fixture objects; the production audit never
        # renames or deletes any storage, including unregistered copies.
        for blob in removed:
            (pool / "objects" / blob[:2] / blob[2:]).unlink()
        shutil.copyfile(duplicate, pool / "packs" / "interrupted-orphan.pack")
        truth = cli("pool", "audit", pool, "--deep")["audit"]
        assert truth["observed"] == 2
        assert truth["objects_unseen_in_observed_roots"] is None
        assert truth["packed"]["committed_files"] == 2
        assert truth["packed"]["unregistered_entries"] == 1
        assert truth["packed"]["record_copies"] == len(ids) + len(removed)
        assert truth["packed"]["distinct_blobs"] == len(ids)
        assert truth["packed"]["retained_packed_only_observed"] == len(removed)

        writer = csv.writer(sys.stdout)
        writer.writerow(("round", "scope", "wall_ms", "cpu_ms", "pack_records", "unique_blobs",
                         "retained_only_packed", "observed_repos", "unregistered_entries"))
        for trial in range(args.rounds):
            for deep in ([False, True] if trial % 2 == 0 else [True, False]):
                before = resource.getrusage(resource.RUSAGE_CHILDREN)
                start = time.perf_counter_ns()
                actual = cli("pool", "audit", pool, *(["--deep"] if deep else []))["audit"]
                wall = (time.perf_counter_ns() - start) / 1_000_000
                after = resource.getrusage(resource.RUSAGE_CHILDREN)
                cpu = (after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime) * 1000
                assert actual == dict(truth, deep=deep)
                writer.writerow((trial, "deep" if deep else "inventory", round(wall, 3), round(cpu, 3),
                                 truth["packed"]["record_copies"], truth["packed"]["distinct_blobs"],
                                 len(removed), truth["observed"], truth["packed"]["unregistered_entries"]))


if __name__ == "__main__":
    main()
