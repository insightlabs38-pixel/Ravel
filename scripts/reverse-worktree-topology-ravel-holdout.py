#!/usr/bin/env python3
"""Undo and redo a real Ravel worktree's exact published shape without rewrites."""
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
before, candidate, git = (x.resolve(strict=True) for x in (a.before, a.candidate, a.ravel_git))
assert sha256(before.read_bytes()).digest() != sha256(candidate.read_bytes()).digest()


def cli(binary, path, *args, expected_error=None):
    out = subprocess.run([binary, "--json", "--at", path, *args], capture_output=True, timeout=250)
    if expected_error:
        assert out.returncode and expected_error in out.stderr.decode(errors="replace"), out
        return
    if out.returncode:
        raise RuntimeError(f"{args}: {out.stderr.decode(errors='replace')}")
    return json.loads(out.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-topology-history-") as temporary:
    root = Path(temporary)
    owner = root / "ravel"
    cli(candidate, root, "git", "import", git, "--from-commit", a.ravel_commit, "--preserve-signed",
        "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
    ancestor = cli(candidate, owner, "show", "@")
    location = owner / "retained-reference"
    before_bytes = (owner / "README.md").read_bytes()
    location.write_bytes(before_bytes)
    author = ("--author-name", "Fixture", "--author-email", "fixture@example.test")
    cli(candidate, owner, "add", location.name)
    original = cli(candidate, owner, "commit", "-m", "Retain a single reference file", *author)["commit"]
    original_tree = cli(candidate, owner, "show", original)["root"]

    cli(candidate, owner, "rm", "--cached", location.name)
    location.unlink()
    location.mkdir()
    expected = {}
    for path in sorted((owner / "docs").rglob("*.md"))[:35]:
        relative = path.relative_to(owner / "docs")
        target = location / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        content = path.read_bytes()
        expected[relative.as_posix()] = content
        target.write_bytes(content)
    assert len(expected) >= 20
    cli(candidate, owner, "add", "--recursive", location.name)
    changed = cli(candidate, owner, "commit", "-m", "Retain the reference as a tree", *author)["commit"]
    changed_tree = cli(candidate, owner, "show", changed)["root"]
    operation = cli(candidate, owner, "op", "log", "--limit", "1")["operations"][0]
    assert operation["after"] == changed and operation["kind"] == "commit"
    unrelated = owner / "Cargo.toml"
    dirty = unrelated.read_bytes() + b"\n# An unrelated local note.\n"
    unrelated.write_bytes(dirty)

    cli(before, owner, "op", "undo", operation["id"], *author, expected_error="file/directory")
    assert cli(candidate, owner, "show", "@")["id"] == changed
    assert {f.relative_to(location).as_posix() for f in location.rglob("*") if f.is_file()} == set(expected)
    undo = cli(candidate, owner, "op", "undo", operation["id"], *author)
    assert location.read_bytes() == before_bytes
    undone = cli(candidate, owner, "show", "@")
    assert undone["id"] == undo["commit"] and undone["root"] == original_tree
    assert undone["parents"] == [changed] and undone["id"] not in {original, changed}
    undo_event = cli(candidate, owner, "op", "show", undo["operation"])["operation"]
    assert undo_event["related"] == operation["id"]

    redo = cli(candidate, owner, "op", "redo", undo["operation"], *author)
    redone = cli(candidate, owner, "show", "@")
    assert redone["id"] == redo["commit"] and redone["root"] == changed_tree
    assert redone["parents"] == [undo["commit"]] and redone["id"] not in {original, changed, undo["commit"]}
    redo_event = cli(candidate, owner, "op", "show", redo["operation"])["operation"]
    assert redo_event["related"] == undo["operation"]
    for path, content in expected.items():
        assert (location / path).read_bytes() == content
    assert {f.relative_to(location).as_posix() for f in location.rglob("*") if f.is_file()} == set(expected)
    assert unrelated.read_bytes() == dirty
    verified = cli(candidate, owner, "verify", "--deep")["verification"]
    assert verified["deep"] and verified.get("pending_worktree") is None

    print(json.dumps({
        "source_git": a.ravel_commit, "native_initial": ancestor["id"], "before_shape": original,
        "tree_shape": changed, "undo_commit": undo["commit"], "redo_commit": redo["commit"],
        "prior_baseline_refused_without_replacing_working_files": True,
        "unrelated_worktree_edit_preserved": True, "verified_files": len(expected),
        "exact_tree_and_ancestry_proof": True,
    }, sort_keys=True))
