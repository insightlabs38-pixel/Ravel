#!/usr/bin/env python3
"""Cross-check a dependent backport prefix on an independently pinned zlib history."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("git_zlib", type=Path)
p.add_argument("base")
a = p.parse_args()
binary, upstream = (part.resolve(strict=True) for part in (a.ravel, a.git_zlib))


def cmd(*argv, checked=True, env=None):
    result = subprocess.run(argv, capture_output=True, env=env, timeout=240)
    if checked and result.returncode:
        raise RuntimeError(f"{argv}: {result.stderr.decode(errors='replace')}")
    return result


with tempfile.TemporaryDirectory(prefix="ravel-backport-zlib-") as scratch:
    root = Path(scratch)
    git = root / "fixture"
    cmd("git", "init", "--quiet", "--initial-branch=main", git)

    def g(*args, **kw):
        return cmd("git", "-C", git, *args, **kw)

    def native(*args, cwd=root):
        return json.loads(cmd(binary, "--json", "--at", cwd, *args).stdout)

    g("config", "user.name", "Ravel Fixture")
    g("config", "user.email", "fixture@example.test")
    g("config", "commit.gpgsign", "false")
    g("fetch", "--quiet", "--no-tags", upstream, a.base)
    g("checkout", "--quiet", "-B", "main", a.base)
    path = git / "deflate.c"
    original = path.read_bytes().splitlines(keepends=True)
    assert len(original) > 1300
    index, opposing, stable = 300, 920, 1300
    patches = {}

    def write(pieces):
        edited = original.copy()
        for at, extra in pieces.items():
            edited[at] = edited[at].rstrip(b"\r\n") + b" /* " + extra.encode() + b" */\n"
        path.write_bytes(b"".join(edited))

    def create(name, hour, pieces):
        write(pieces)
        g("add", "deflate.c")
        date = f"2026-12-21T0{hour}:00:00Z"
        env = dict(os.environ, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)
        g("commit", "--quiet", "-m", name, env=env)
        patches[name] = g("rev-parse", "HEAD").stdout.decode().strip()

    g("checkout", "--quiet", "-b", "upstream")
    create("introduce backport context", 4, {index: "initial fixture edit"})
    create("consume backport context", 2, {index: "final fixture edit"})
    create("genuine overlapping change", 3, {index: "final fixture edit", opposing: "upstream overlap"})
    create("unattempted follow-up", 1, {index: "final fixture edit", opposing: "upstream overlap", 550: "later"})
    g("checkout", "--quiet", "-b", "release", a.base)
    create("independent release changes", 5, {opposing: "release overlap", stable: "release-only edit"})
    g("checkout", "--quiet", "-b", "verified")
    fixed = os.environ | {"GIT_COMMITTER_DATE": "2026-12-21T06:00:00Z"}
    for key in ["introduce backport context", "consume backport context"]:
        g("cherry-pick", "--no-edit", patches[key], env=fixed)
    git_prefix = g("rev-parse", "HEAD").stdout.decode().strip()
    rejected = g("cherry-pick", "--no-edit", patches["genuine overlapping change"], checked=False)
    assert rejected.returncode and b"CONFLICT" in (rejected.stdout + rejected.stderr)
    assert g("rev-parse", "HEAD").stdout.decode().strip() == git_prefix
    g("cherry-pick", "--abort")
    g("checkout", "--quiet", "main")

    checkout = root / "native"
    native("git", "import", git, "--into", checkout, "--compact-blobs", "--group-metadata")
    git.rename(root / "git-offline")

    def inv():
        return [(str(path.relative_to(checkout)), path.stat().st_size, path.stat().st_mtime_ns)
                for path in sorted((checkout / ".ravel").rglob("*"))
                if path.is_file() and not path.name.endswith(("-wal", "-shm"))]
    before = inv()
    branches = native("branch", cwd=checkout)
    common = ("backport-status", "--upstream", "upstream", "--release", "release")
    individual = native(*common, "--plan", cwd=checkout)["backport_status"]
    report = native(*common, "--series", cwd=checkout)["backport_status"]
    assert "series" not in individual
    by_name = {row["subject"]: row for row in individual["rows"]}
    assert by_name["consume backport context"]["replay"]["outcome"] == "conflicted"
    series = report["series"]
    assert (series["considered"], series["completed"], series["remaining"]) == (4, 2, 2)
    assert [step["source"] for step in series["steps"]] == [
        by_name[name]["commit"]
        for name in ("introduce backport context", "consume backport context", "genuine overlapping change")
    ]
    assert series["steps"][-1]["outcome"] == "conflicted"
    assert series["steps"][-1]["conflicts"][0]["path"] == "deflate.c"
    assert series["steps"][1]["before_tree"] == series["steps"][0]["after_tree"]
    actual_prefix = native("show", "verified", cwd=checkout)["root"]
    assert series["prefix_tree"] == actual_prefix
    assert native("branch", cwd=checkout) == branches and inv() == before
    offline = root / "git-offline"
    exact_file = cmd("git", "-C", offline, "show", f"{git_prefix}:deflate.c").stdout
    print(json.dumps({
        "zlib_git_pin": a.base, "controlled_source_commits": patches,
        "git_cherry_pick_prefix": git_prefix, "prefix_native_tree": actual_prefix,
        "selected_deflate_sha256": sha256(exact_file).hexdigest(),
        "candidate_steps": series["considered"], "completed_steps": series["completed"],
        "stopped_on_exact_matching_conflict": True,
        "dependent_commit_alone_conflicted": True,
        "parent_order_with_skewed_timestamps": True,
        "no_native_objects_or_refs_changed": True,
    }, sort_keys=True))
