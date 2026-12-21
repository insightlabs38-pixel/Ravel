#!/usr/bin/env python3
"""Compare native edit traces with Git ancestry and zero-context patch IDs."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary, donor = (Path(p).resolve(strict=True) for p in sys.argv[1:3])
exact_input = sys.argv[3]
assert len(exact_input) >= 8


def git(*args):
    return subprocess.check_output(["git", "-C", donor, *args], timeout=180)


def ancestor(commit, branch):
    process = subprocess.run(["git", "-C", donor, "merge-base", "--is-ancestor", commit, branch],
                             timeout=20, capture_output=True)
    assert process.returncode in (0, 1), process.stderr
    return process.returncode == 0


def patch_id(rev):
    patch = git("show", "--format=", "--no-ext-diff", "--no-textconv", "--unified=0", rev)
    raw = subprocess.check_output(["git", "patch-id", "--stable"], input=patch, timeout=30)
    return raw.split()[0].decode()


old = git("rev-parse", f"{exact_input}^{{commit}}").decode().strip()
refs = git("for-each-ref", "--format=%(refname) %(objectname)", "refs/heads", "refs/tags")
with tempfile.TemporaryDirectory(prefix="ravel-trace-real-") as work:
    root = Path(work)
    repo = root / "native"

    def ravel(at, *args):
        call = subprocess.run([binary, "--at", at, "--json", *args],
                              timeout=360, capture_output=True)
        assert call.returncode == 0, call.stderr.decode()
        return json.loads(call.stdout)

    ravel(root, "git", "import", donor, "--into", repo, "--preserve-signed",
          "--preserve-encoding", "--preserve-object-tags", "--compact-blobs", "--group-metadata")
    native = ravel(repo, "git", "map", old)["native"]
    tic = time.monotonic()
    trace = ravel(repo, "trace-change", native)["change_trace"]
    elapsed = time.monotonic() - tic
    branch_rows = {row["label"].removeprefix("branch:"): row for row in trace["heads"]
                   if row["label"].startswith("branch:")}

    comparisons = {}
    for branch in ("develop", "next-stable", "2.0.x", "2.1.x", "2.2.x", "2.3.x"):
        found = branch_rows[branch]
        by_ancestry = ancestor(old, branch)
        assert by_ancestry == found["by_ancestry"], found
        row = {"ancestry": by_ancestry, "native_presence": found["presence"]}
        if branch in ("develop", "next-stable"):
            assert found["presence"] == "carried" and not by_ancestry
            source = ravel(repo, "git", "map-native", found["carrier"])["git_mappings"]
            git_copy = next(entry["git"] for entry in source if entry["algorithm"] == "sha1")
            assert git_copy != old and ancestor(git_copy, branch)
            row["exact_copy_git"] = git_copy
            row["matches_git_zero_context_patch_id"] = patch_id(git_copy) == patch_id(old)
        elif branch == "2.3.x":
            assert found["presence"] == "carried" and by_ancestry
        else:
            assert found["presence"] == "absent"
        comparisons[branch] = row

    print(json.dumps({
        "git_input": old,
        "git_donor_refs_sha256": hashlib.sha256(refs).hexdigest(),
        "git_donor_refs": len(refs.splitlines()),
        "trace_heads": len(trace["heads"]),
        "stats": trace["stats"],
        "observed_once_debug_seconds": round(elapsed, 4),
        "branches": comparisons,
    }, sort_keys=True))
