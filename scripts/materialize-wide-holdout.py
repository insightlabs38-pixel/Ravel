#!/usr/bin/env python3
"""Compare exact materialization of real source and large ASCII/Unicode directories."""
import argparse
import csv
import hashlib
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute, tree_material = (helpers[k] for k in (
    "argv", "digest", "execute", "tree_material"))
timed = runpy.run_path(str(Path(__file__).with_name("s3-wide-descriptor-holdout.py")))["timed"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "source_git", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("source_commit")
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six rotated pairs are required")
    old, candidate, source, scratch = (getattr(args, name).resolve()
                                       for name in ("baseline", "candidate", "source_git", "scratch"))
    print("baseline", digest(old), "candidate", digest(candidate), "source",
          args.source_commit, file=sys.stderr)
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("family", "pair", "arm", "elapsed_ns", "cpu_s", "peak_rss_kib",
                   "files", "directories", "payload_manifest"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-wide-mat-") as tmp:
        root = Path(tmp)
        sample = root / "child-usage"
        subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-o", sample,
                        Path(__file__).with_name("s3-holdout-child-usage.c")], check=True)
        git, repo = root / "fixture.git", root / "native"
        subprocess.run(["git", "clone", "--quiet", "--bare", "--no-tags",
                        "--single-branch", "-b", "develop", "--no-local", source, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop",
                        args.source_commit], check=True)
        execute(argv(old, root, "git", "import", git, "--into", repo))
        shutil.rmtree(git)
        scratch_name = "zz-fixture-deep"
        for family, count in (("flat", 8192), ("mixed", 8192), ("tail-unicode", 8192), ("dense", 192)):
            folder = repo / scratch_name / family
            folder.mkdir(parents=True)
            for index in range(count):
                suffix = "-café" if family == "mixed" and index % 7 == 0 else ""
                prefix = "Upper" if family == "mixed" and index % 5 == 0 else "name"
                (folder / f"{prefix}-{index:06}{suffix}.txt").write_bytes(hashlib.shake_256(
                    f"{family}/{index}".encode()).digest(37 + index % 123))
        (repo / scratch_name / "tail-unicode" / "zz-last-café.txt").write_bytes(b"late fold fallback")
        subprocess.run(argv(old, repo, "add", "--recursive", scratch_name), stdout=subprocess.DEVNULL,
                       check=True)
        execute(argv(old, repo, "commit", "-m", "Wide local materialization fixture",
                     "--author-name", "Fixture", "--author-email", "fixture@example.test"))
        for family, select in (
            ("real-source", "src/format.rs"),
            ("flat-one", f"{scratch_name}/flat/name-006117.txt"),
            ("mixed-one", f"{scratch_name}/mixed/Upper-000035-café.txt"),
            ("late-unicode-one", f"{scratch_name}/tail-unicode/name-006117.txt"),
            ("dense", f"{scratch_name}/dense"),
        ):
            reference = None
            for pair in range(args.rounds):
                variants = (("stock", old), ("candidate", candidate))
                for arm, exe in variants if pair % 2 == 0 else variants[::-1]:
                    dest = root / "fresh"
                    receipt, elapsed, cpu, rss = timed(sample, argv(
                        exe, repo, "materialize", "--path", select, "--into", dest))
                    proof = tree_material(dest)
                    if reference is None:
                        reference = (receipt, proof)
                    assert (receipt, proof) == reference
                    result = receipt["sparse_export"]
                    assert result["files"] == (192 if family == "dense" else 1)
                    rows.writerow((family, pair + 1, arm, elapsed, cpu, rss, result["files"],
                                   result["directories"], proof))
                    sys.stdout.flush()
                    shutil.rmtree(dest)


if __name__ == "__main__":
    main()
