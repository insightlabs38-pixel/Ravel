#!/usr/bin/env python3
"""Recover reviewed wide refs and an annotated tag from a real incremental Git capsule."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import os
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("git_source", type=Path)
p.add_argument("git_commit")
p.add_argument("--refs", type=int, default=2048)
a = p.parse_args()
binary, source = (item.resolve(strict=True) for item in (a.ravel, a.git_source))
assert 2 <= a.refs <= 4096

env = os.environ.copy()
env.update(GIT_AUTHOR_NAME="Qualification", GIT_AUTHOR_EMAIL="qualification@example.test",
           GIT_COMMITTER_NAME="Qualification", GIT_COMMITTER_EMAIL="qualification@example.test",
           GIT_COMMITTER_DATE="2026-12-20T12:00:00+00:00")


def run(*cmd, input=None, check=True):
    record = subprocess.run(cmd, env=env, input=input, capture_output=True, timeout=240)
    if check and record.returncode:
        raise RuntimeError(f"{list(map(str, cmd))}: {record.stderr.decode(errors='replace')}")
    return record


def git(repo, *cmd, input=None):
    return run("git", "-C", repo, *cmd, input=input).stdout.decode().strip()


with tempfile.TemporaryDirectory(prefix="ravel-wide-bundle-ref-set-") as tmp:
    root = Path(tmp)
    sender = root / "snapshot.git"
    run("git", "clone", "--quiet", "--bare", "--no-local", "--no-tags", source, sender)
    fmt = git(sender, "rev-parse", "--show-object-format")
    assert git(sender, "rev-parse", a.git_commit) == a.git_commit
    past = git(sender, "rev-list", "--first-parent", "--max-count=34", a.git_commit).splitlines()
    assert len(past) == 34
    aliases = {f"reviewed/{i:04}": past[i % 32] for i in range(a.refs)}
    unpublished = {"reviewed/omitted": past[3], "handoff-base": past[-1]}
    git(sender, "update-ref", "--stdin", input="".join(
        f"create refs/heads/{name} {oid}\n"
        for name, oid in (aliases | unpublished).items()
    ).encode())
    git(sender, "tag", "-a", "checked-release", "-m", "Offline reviewed release", past[5])
    exact_tag = git(sender, "rev-parse", "refs/tags/checked-release")
    independent = {f"refs/heads/{name}": oid for name, oid in aliases.items()}
    independent["refs/tags/checked-release"] = exact_tag
    high = "reviewed/0000"
    command = [binary, "--at", root, "--json", "git"]
    manifest = root / "authority.json"
    args = [word for name in aliases if name != high for word in ("--branch", name)]
    manifest.write_bytes(run(*command, "capture-ref-set", sender, "--head", high, *args,
                             "--tag", "checked-release").stdout)
    base = root / "prerequisite.bundle"
    latest = root / "increment.bundle"
    git(sender, "bundle", "create", base, "refs/heads/handoff-base")
    git(sender, "bundle", "create", latest, "--branches=reviewed/*",
        "refs/tags/checked-release", "^refs/heads/handoff-base")
    count = len(git(sender, "bundle", "list-heads", latest).splitlines())
    assert count == len(independent) + 1
    sender.rename(root / "sender-offline")
    into = root / "converted"
    args = ("import-bundle", latest, "--base-bundle", base, "--ref-set", manifest)
    copies = base.stat().st_size + latest.stat().st_size
    denied = run(*command, *args, "--into", into, "--bundle-byte-budget", str(copies - 1), check=False)
    assert denied.returncode and not into.exists()
    report = json.loads(run(*command, *args, "--into", into, "--bundle-byte-budget", str(copies),
                            "--ref-budget", str(len(independent))).stdout)["git_bundle_import"]
    assert (report["branches"], report["tags"], report["active_branch"]) == (a.refs, 1, high)
    run(binary, "--at", into, "verify", "--deep")
    reverse = root / "reverse.git"
    run(binary, "--at", into, "git", "export", "--packed", "--algorithm", fmt, "--into", reverse)
    check = git(reverse, "for-each-ref", "--format=%(refname) %(objectname)").splitlines()
    assert dict(row.split(" ", 1) for row in check) == independent
    assert git(reverse, "symbolic-ref", "HEAD") == f"refs/heads/{high}"
    git(reverse, "fsck", "--full", "--strict")
    print(json.dumps({
        "input_git_tip": a.git_commit, "object_format": fmt,
        "active_branch": high, "exact_branches": a.refs, "exact_annotated_tag": exact_tag,
        "base_stored_bytes": base.stat().st_size, "increment_stored_bytes": latest.stat().st_size,
        "manifest_sha256": sha256(manifest.read_bytes()).hexdigest(),
        "git_ref_targets_match": True, "git_strict_fsck": True, "sender_offline": True,
        "one_byte_short_refused": True, "extra_advertised_branch_excluded": True,
    }, sort_keys=True))
