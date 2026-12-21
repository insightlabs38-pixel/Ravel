#!/usr/bin/env python3
"""Acquire exact file triples for a read-only three-way merge differential."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

app = argparse.ArgumentParser(description=__doc__)
app.add_argument("git", type=Path)
app.add_argument("upstream")
app.add_argument("destination")
app.add_argument("--into", type=Path, required=True)
app.add_argument("--limit", type=int, default=160)
ap = app.parse_args()
repo = ap.git.resolve(strict=True)
target = ap.into
target.mkdir()


def git(*parts, stop=True):
    run = subprocess.run(["git", "-C", repo, *parts], capture_output=True,
                         env={**os.environ, "GIT_OPTIONAL_LOCKS": "0"}, timeout=20)
    if stop:
        assert run.returncode == 0, run.stderr.decode(errors="replace")
    return run.stdout if run.returncode == 0 else None


def body(rev, path):
    size = git("cat-file", "-s", f"{rev}:{path}", stop=False)
    if size is None or int(size) > (256 << 10):
        return None
    raw = git("show", f"{rev}:{path}")
    if b"\0" in raw or not raw:
        return None
    try:
        raw.decode("utf-8")
    except UnicodeDecodeError:
        return None
    return raw


def merge(base, ours, theirs, algorithm):
    ans = subprocess.run(["git", "merge-file", "-p", f"--diff-algorithm={algorithm}",
                          ours, base, theirs], capture_output=True, timeout=20)
    assert 0 <= ans.returncode < 128, ans.stderr.decode(errors="replace")
    return {"conflicted": ans.returncode != 0,
            "exact_sha256": hashlib.sha256(ans.stdout).hexdigest() if ans.returncode == 0 else None}


upstream = git("rev-parse", f"{ap.upstream}^{{commit}}").decode().strip()
destination = git("rev-parse", f"{ap.destination}^{{commit}}").decode().strip()
history = git("rev-list", "--no-merges", upstream, "--not", destination).decode().splitlines()
history.sort(key=lambda name: hashlib.sha256(("ravel merge baseline:" + name).encode()).digest())
manifest = []
for commit in history:
    parent = git("rev-parse", f"{commit}^", stop=False)
    if parent is None:
        continue
    parent = parent.decode().strip()
    paths = git("diff-tree", "--no-commit-id", "--no-renames", "--diff-filter=M",
                "--name-only", "-r", "-z", parent, commit).split(b"\0")[:-1]
    for raw in sorted(paths):
        try:
            path = raw.decode("utf-8")
        except UnicodeDecodeError:
            continue
        base, ours, theirs = (body(at, path) for at in (parent, destination, commit))
        if not all((base, ours, theirs)) or base in (ours, theirs) or ours == theirs:
            continue
        if not any(bl.count(b"\n") > 14 for bl in (base, ours, theirs)):
            continue
        case = target / f"{len(manifest):04}"
        case.mkdir()
        for name, text in [("base", base), ("ours", ours), ("theirs", theirs)]:
            (case / name).write_bytes(text)
        report = {"case": case.name, "parent": parent, "change": commit, "path": path,
                  "inputs": {name: hashlib.sha256(payload).hexdigest()
                             for name, payload in [("base", base), ("ours", ours), ("theirs", theirs)]},
                  "git": {algorithm: merge(case/"base", case/"ours", case/"theirs", algorithm)
                          for algorithm in ("myers", "histogram")},
                  "git_swapped": {algorithm: merge(case/"base", case/"theirs", case/"ours", algorithm)
                                  for algorithm in ("myers", "histogram")}}
        manifest.append(report)
        if len(manifest) >= ap.limit:
            break
    if len(manifest) >= ap.limit:
        break
(target / "census.json").write_text(json.dumps({"git_version": git("--version").decode().strip(),
    "upstream": upstream, "destination": destination, "cases": manifest}, sort_keys=True) + "\n")
print(f"{len(manifest)} exact read-only three-way file triples")
