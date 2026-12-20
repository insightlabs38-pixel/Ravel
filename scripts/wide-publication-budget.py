#!/usr/bin/env python3
"""Deep publication proof on a disposable copy of a wide native Git import."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary", type=Path, help="Ravel executable with publication object budgets")
    p.add_argument("source", type=Path, help="quiescent, standalone wide native fixture")
    p.add_argument("into", type=Path, help="new directory for the disposable copy and receipts")
    args = p.parse_args()
    binary, source, into = args.binary.resolve(), args.source.resolve(), args.into.resolve()
    old_meta = source / ".ravel"
    if source in into.parents or into == source:
        p.error("destination must be outside the source")
    if not old_meta.is_dir() or old_meta.is_symlink() or not (old_meta / "pool").is_dir():
        p.error("source must contain an ordinary local repository and private pool")
    if any((old_meta / item).exists() for item in ("POOL_BINDING", "state.sqlite-wal", "state.sqlite-shm", "state.sqlite-journal")):
        p.error("source must use a private pool and be quiescent")
    # Fixtures may be copied or archived, but mutable metadata is never shared.
    for root, dirs, files in os.walk(old_meta, followlinks=False):
        if any((Path(root) / item).is_symlink() for item in [*dirs, *files]):
            p.error("source fixture must not include symlinks")
    into.mkdir()
    shutil.copytree(old_meta, into / ".ravel")
    workspace = into / "ravel-budget-qualification-new.txt"
    workspace.write_bytes(b"A single explicit staged file after a million-object history.\n")

    def call(label, *arguments, ok=True):
        started = time.monotonic()
        child = subprocess.run([binary, "--json", *arguments], cwd=into, text=True, capture_output=True)
        duration = round(time.monotonic() - started, 3)
        (into / f"{label}.json").write_text(child.stdout)
        (into / f"{label}.stderr").write_text(child.stderr)
        if (child.returncode == 0) != ok:
            raise RuntimeError((arguments, child.returncode, child.stdout, child.stderr))
        return (json.loads(child.stdout) if ok else child.stdout + child.stderr), duration

    old = call("before", "show", "@")[0]["id"]
    call("staged", "add", workspace.name)
    commit_args = (
        "commit", "--author-name", "A", "--author-email", "a@example.test", "-m",
        "Verify a million-object history before publishing one staged file",
    )
    rejection, reject_time = call("default", *commit_args, ok=False)
    assert "object verification exceeds work budget" in rejection
    assert call("after-refusal", "show", "@")[0]["id"] == old
    budget = ("--object-budget", "2000000")
    commit, commit_time = call("commit", *commit_args, *budget)
    head = call("after", "show", "@")[0]
    assert head["id"] == commit["commit"] and head["parents"] == [old]
    branch, branch_time = call("branch", "wide-proof", *budget)
    tag, tag_time = call("tag", "wide-proof", *budget)
    assert branch["tip"] == tag["tags"][0]["target"] == head["id"]
    check, verify_time = call("deep", "verify", "--deep", *budget)
    receipt = check["verification"]
    assert receipt["deep"] and receipt["staged"] == 0 and receipt["objects"]["blobs"] > 1_000_000
    print(json.dumps({
        "default_refused_without_moving_tip": True, "explicit_object_budget": 2_000_000,
        "deep_verification": receipt["objects"], "old_tip": old, "new_tip": head["id"],
        "default_refusal_seconds": reject_time, "admitted_commit_seconds": commit_time,
        "branch_seconds": branch_time, "tag_seconds": tag_time, "deep_recheck_seconds": verify_time,
    }, sort_keys=True))


if __name__ == "__main__":
    main()
