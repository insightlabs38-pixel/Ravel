#!/usr/bin/env python3
"""Verify fresh adoption of an actual dirty, detached reftable worktree."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

binary, source = [Path(x).resolve(strict=True) for x in sys.argv[1:3]]
sample = sys.argv[3]


def git(at, *args):
    return subprocess.check_output(["git", "-C", at, *args], stderr=subprocess.PIPE, timeout=90)


def ravel(at, *args):
    result = subprocess.run([binary, "--json", "--at", at, *args], capture_output=True, timeout=180)
    assert not result.returncode, result.stderr.decode()
    return json.loads(result.stdout)


original = git(source, "rev-parse", "HEAD").decode().strip()
algorithm = git(source, "rev-parse", "--show-object-format").decode().strip()
expected_bytes = git(source, "show", f"{original}:{sample}")

with tempfile.TemporaryDirectory(prefix="ravel-detached-reftable-") as scratch:
    at = Path(scratch)
    common, worktree, native, returned = (at / n for n in ("common", "linked", "native", "returned"))
    git(at, "clone", "--no-hardlinks", "--no-checkout", source, common)
    git(common, "refs", "migrate", "--ref-format=reftable", "--no-reflog")
    git(common, "worktree", "add", "--detach", worktree, original)
    with (worktree / sample).open("ab") as out:
        out.write(b"\nUncommitted control bytes\n")
    admin = common / ".git" / "worktrees" / worktree.name
    controls = [worktree / ".git", *(admin / n for n in ("HEAD", "index", "gitdir", "commondir"))]
    for table in (common / ".git" / "reftable", admin / "reftable"):
        controls.extend(p for p in table.iterdir() if p.is_file())
    def receipts():
        return {str(p.relative_to(at)): hashlib.sha256(p.read_bytes()).hexdigest() for p in controls}

    before = receipts()
    dirty = (worktree / sample).read_bytes()
    try_wrong = subprocess.run([binary, "--json", "git", "import", worktree,
                                "--linked-common", common, "--reftable",
                                "--from-commit", "1" * len(original),
                                "--into", at / "wrong"], cwd=at, capture_output=True, timeout=30)
    assert try_wrong.returncode and not (at / "wrong").exists()
    report = ravel(at, "git", "import", worktree, "--linked-common", common, "--reftable",
                   "--from-commit", original, "--preserve-signed", "--preserve-encoding",
                   "--checkout", "--into", native)["import"]
    assert report["head"] == "main" and report["branches"] == 1
    assert (native / sample).read_bytes() == expected_bytes
    assert receipts() == before and (worktree / sample).read_bytes() == dirty
    ravel(native, "verify", "--deep")
    ravel(native, "git", "export", "--algorithm", algorithm, "--packed", "--reftable", "--into", returned)
    assert git(returned, "rev-parse", "refs/heads/main").decode().strip() == original
    git(returned, "refs", "verify", "--strict")
    git(returned, "fsck", "--strict")
    count = len(git(returned, "rev-list", "--objects", "refs/heads/main").splitlines())
    assert git(source, "rev-parse", "HEAD").decode().strip() == original
    print(json.dumps({"algorithm": algorithm, "exact_detached_commit": original,
                      "original_and_linked_controls_unchanged": True,
                      "dirty_body_excluded": True, "strict_git_objects": count,
                      "wrong_explicit_commit_refused": True}, sort_keys=True))
