#!/usr/bin/env python3
"""Compare exact migrated worktrees, including a large tracked-file holdout."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time

helper = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed, tree_material = (
    helper[name] for name in ("argv", "execute", "timed", "tree_material")
)
parser = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "ripgrep_bare", "scratch"):
    parser.add_argument(name, type=lambda path: Path(path).resolve(strict=True))
args = parser.parse_args()
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
assert args.baseline.read_bytes() != args.candidate.read_bytes()
assert subprocess.check_output(
    ["git", "-C", args.ripgrep_bare, "rev-parse", "compat-holdout"],
    text=True,
).strip() == pin
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("case", "pairs", "arm", "elapsed_ns", "ravel_cpu_s", "git_head", "tree_sha256"))
with tempfile.TemporaryDirectory(prefix="ravel-git-checkout-", dir=args.scratch) as tmp:
    top = Path(tmp)
    refused = top / "unsupported"
    negative = subprocess.run(
        argv(args.candidate, top, "git", "import", args.ripgrep_bare, "--branch",
             "compat-holdout", "--into", refused, "--checkout"),
        capture_output=True,
    )
    assert negative.returncode != 0 and b"unqualified native file mode" in negative.stderr
    assert not refused.exists()
    for case in ("ripgrep", "opaque"):
        root = top / case
        root.mkdir()
        expected = root / "expected"
        expected.mkdir()
        source = root / "source"
        subprocess.run(["git", "clone", "--quiet", "--single-branch", "--no-tags",
                        "--branch", "compat-holdout", args.ripgrep_bare, source], check=True)
        # Retain the original link and its history in the ancestor. Remove
        # only the link from the new tip to exercise supported native files.
        subprocess.run(["git", "-C", source, "rm", "--quiet", "HomebrewFormula"], check=True)
        if case == "opaque":
            (source / "opaque-data").write_bytes(hashlib.shake_256(
                b"ravel git checkout opaque control"
            ).digest(16 << 20))
            subprocess.run(["git", "-C", source, "add", "opaque-data"], check=True)
        subprocess.run(["git", "-C", source, "-c", "user.name=Checkout Fixture",
                        "-c", "user.email=fixture@example.test",
                        "-c", "commit.gpgsign=false", "commit", "--quiet",
                        "--date=2026-12-19T18:00:00Z",
                        "-m", f"Explicit {case} checkout holdout"],
                       env={**os.environ, "GIT_COMMITTER_DATE": "2026-12-19T18:00:00Z"},
                       check=True)
        git_head = subprocess.check_output(
            ["git", "-C", source, "rev-parse", "compat-holdout"], text=True,
        ).strip()
        archive = root / "ref.tar"
        with archive.open("wb") as tar:
            subprocess.run(["git", "-C", source, "archive", git_head], stdout=tar, check=True)
        with tarfile.open(archive) as tar:
            tar.extractall(expected, filter="data")
        archive.unlink()
        expected_tree = tree_material(expected)
        native_reference = None
        for pair in range(6):
            arms = ("baseline", "candidate") if pair % 2 == 0 else ("candidate", "baseline")
            for arm in arms:
                exe = getattr(args, arm)
                into, materialized = root / "native", root / "worktree"
                common = ("git", "import", source, "--branch", "compat-holdout", "--into", into)
                start = time.perf_counter_ns()
                receipt, _, cpu, _ = timed(argv(
                    exe, root, *common, *(("--checkout",) if arm == "candidate" else ()),
                ))
                if arm == "baseline":
                    _, _, export_cpu, _ = timed(argv(exe, into, "materialize", "--into", materialized))
                    cpu += export_cpu
                    subprocess.run(["cp", "-a", "--reflink=never", str(materialized) + "/.", into],
                                   check=True)
                elapsed = time.perf_counter_ns() - start
                assert receipt["import"].pop("worktree_materialized") == (arm == "candidate")
                # Exact native import IDs and Git-tree contents; authority proof is untimed.
                mapped = execute(argv(exe, into, "git", "map", git_head))
                verified = execute(argv(exe, into, "verify", "--deep"))
                native = (receipt, mapped, verified)
                if native_reference is None:
                    native_reference = native
                assert native_reference == native
                assert not execute(argv(exe, into, "status"))["paths"]
                # Tree fingerprint excludes only the independently verified native administration.
                scratch_tree = root / "trees"
                scratch_tree.mkdir()
                for path in into.iterdir():
                    if path.name != ".ravel":
                        path.rename(scratch_tree / path.name)
                assert tree_material(scratch_tree) == expected_tree
                out.writerow((case, pair, arm, elapsed, cpu, git_head, expected_tree))
                shutil.rmtree(scratch_tree)
                shutil.rmtree(into)
                if materialized.exists():
                    shutil.rmtree(materialized)
        shutil.rmtree(root)
