#!/usr/bin/env python3
"""Capture mixed explicit leaves and recursive history scopes on Ravel itself."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("before", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("ravel_git", type=Path)
p.add_argument("ravel_commit")
a = p.parse_args()
before, ravel, source = (x.resolve(strict=True) for x in (a.before, a.candidate, a.ravel_git))
assert sha256(before.read_bytes()).digest() != sha256(ravel.read_bytes()).digest()


def command(binary, at, *args, fail=False):
    result = subprocess.run(
        [binary, "--at", at, "--json", *args], capture_output=True, timeout=240
    )
    if fail:
        assert result.returncode, args
        return
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-mixed-stage-real-") as directory:
    root = Path(directory)
    repo = root / "native"
    command(ravel, root, "git", "import", source, "--from-commit", a.ravel_commit,
            "--preserve-signed", "--compact-blobs", "--group-metadata", "--checkout", "--into", repo)
    base = command(ravel, repo, "show", "@")["id"]
    readme = repo / "README.md"
    readme.write_bytes(readme.read_bytes() + b"\nWorktree only: stage from a real repository.\n")
    docs = sorted((repo / "docs").glob("**/*.md"))
    assert docs
    tracked_selected = next(path for path in docs if path.parent != repo / "docs")
    selected_dir = tracked_selected.parent
    tracked_selected.write_bytes(tracked_selected.read_bytes() + b"\nScope-only add.\n")
    (repo / "Cargo.lock").write_bytes((repo / "Cargo.lock").read_bytes() + b"\n# remains uncommitted\n")
    gone = "scripts/package-local.sh"
    (repo / gone).unlink()
    values = ("add", "--recursive", "--include-deletions",
              selected_dir.relative_to(repo).as_posix(), "README.md", gone)
    old_status = command(ravel, repo, "status")
    command(before, repo, *values, fail=True)
    assert command(ravel, repo, "status") == old_status
    assert all(not row.get("staged") for row in old_status["paths"])
    # The former command refused the mixed request without changing the
    # pinned revision. The candidate records the complete selected edit set.
    assert command(ravel, repo, "show", "@")["id"] == base
    stage = command(ravel, repo, *values)
    assert stage["removed"] == [gone]
    assert {"README.md", tracked_selected.relative_to(repo).as_posix()} <= {
        entry["path"] for entry in stage["staged"]
    }
    assert "Cargo.lock" not in {entry["path"] for entry in stage["staged"]}
    new = command(ravel, repo, "commit", "-m", "Exact mixed-scope change",
                  "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]
    delta = command(ravel, repo, "diff", "--name-only", "--from", base, "--to", new)
    expected = sorted(("README.md", gone, tracked_selected.relative_to(repo).as_posix()))
    assert sorted(delta["paths"]) == expected, (delta, expected)
    command(ravel, repo, "verify", "--deep")
    assert (repo / "Cargo.lock").read_bytes().endswith(b"# remains uncommitted\n")
    print(json.dumps({
        "source_git": a.ravel_commit, "native_before": base, "native_after": new,
        "exact_changed_paths": expected, "unrelated_dirty_worktree_preserved": True,
        "prior_commit_remained_exact_after_refusal": True,
        "prior_staged_index_remained_empty": True, "receiver_verified": True,
    }, sort_keys=True))
