#!/usr/bin/env python3
"""Verify two mixed-format Git histories from one native Project handoff."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary, ravel_git, qoi_git = (Path(p).resolve(strict=True) for p in sys.argv[1:4])
want_ravel = sys.argv[4]
assert len(want_ravel) == 64


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], timeout=180)


def native(at, *args):
    return subprocess.run([binary, "--json", "--at", at, *args],
                          capture_output=True, timeout=300)


def cli(at, *args):
    result = native(at, *args)
    assert result.returncode == 0, result.stderr.decode()
    return json.loads(result.stdout)


def capture(repo, revision, algorithm):
    assert git(repo, "rev-parse", "--show-object-format").decode().strip() == algorithm
    heads = git(repo, "rev-list", "--topo-order", "--parents", revision)
    return {
        "git_algorithm": algorithm,
        "git_head": git(repo, "rev-parse", revision).decode().strip(),
        "commits": len(heads.splitlines()),
        "ordered_ancestry_sha256": hashlib.sha256(heads).hexdigest(),
    }


with tempfile.TemporaryDirectory(prefix="ravel-handoff-mixed-real-") as tmp:
    root = Path(tmp)
    sources = {
        "codec": (qoi_git, "HEAD", "sha1"),
        "engine": (ravel_git, want_ravel, "sha256"),
    }
    expected = {name: capture(*source) for name, source in sources.items()}
    project = root / "project"
    project.mkdir()
    cli(project, "project", "init", "mixed-history")
    for name, (repo, _, _) in sources.items():
        into = root / name
        cli(root, "git", "import", repo, "--from-commit", expected[name]["git_head"],
            "--into", into, "--preserve-signed", "--compact-blobs", "--group-metadata")
        cli(project, "project", "component", "add", name, "--repo", into,
            "--mount", f"source/{name}")
    snapshot = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    late = root / "engine"
    (late / "later.txt").write_text("This is not in the handoff.\n")
    cli(late, "add", "later.txt")
    cli(late, "commit", "-m", "New local successor", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    (late / "later.txt").write_text("Nor are these dirty worktree bytes.\n")
    into = root / "handoff"
    args = ("project", "git-handoff", snapshot, "--component-format", "engine=sha256",
            "--component-format", "codec=sha1")
    assert native(project, *args, "--expect", "0" * 64, "--into", into).returncode
    assert not into.exists()
    started = time.monotonic()
    handoff = cli(project, *args, "--expect", snapshot, "--into", into)["git_handoff"]
    elapsed = time.monotonic() - started
    assert handoff["complete_component_set"] and handoff["snapshot"] == snapshot
    assert json.loads((into / "handoff.json").read_text()) == handoff
    assert native(project, *args, "--into", into).returncode
    for name in ["project", "engine", "codec"]:
        (root / name).rename(root / f"{name}-offline")
    validated = []
    for row in handoff["components"]:
        repo = into / row["git_path"]
        wanted = expected[row["name"]]
        assert capture(repo, "HEAD", row["git_algorithm"]) == wanted
        assert row["git_head"] == wanted["git_head"]
        assert len(list((repo / "objects" / "pack").glob("*.pack"))) == 1
        git(repo, "fsck", "--full", "--strict")
        absent = subprocess.run(["git", "-C", repo, "cat-file", "-e", "HEAD:later.txt"],
                                capture_output=True, timeout=20)
        assert absent.returncode
        validated.append({"name": row["name"], **wanted, "git_objects": row["git_objects"]})
    assert len(validated) == 2
    print(json.dumps({
        "components": validated, "native_snapshot": snapshot, "source_owners_offline": True,
        "exact_heads_and_ancestry": True, "strict_independent_git_fsck": True,
        "newer_commit_and_dirty_bytes_excluded": True,
        "stale_expected_snapshot_and_occupied_target_refused": True,
        "wall_seconds_single_run": round(elapsed, 3),
    }, sort_keys=True))
