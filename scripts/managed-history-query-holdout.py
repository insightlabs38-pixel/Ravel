#!/usr/bin/env python3
"""Verify exact immutable Change selectors on a real local Git-derived history."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ravel, source, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:]]
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-managed-query-") as tmp:
    top = Path(tmp)
    git, native = top / "git", top / "native"
    subprocess.run(["git", "clone", "--quiet", "--no-hardlinks", "--single-branch",
                    "--branch", "compat-holdout", source, git], check=True)

    def upstream(*argv):
        return subprocess.check_output([
            "git", "-C", git, "-c", "user.name=Fixture", "-c",
            "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", *argv],
            stderr=subprocess.PIPE).decode().strip()

    def run(root, *argv, fails=False):
        p = subprocess.run([ravel, "--json", "--at", root, *map(str, argv)],
                           capture_output=True)
        assert (p.returncode != 0) == fails, (argv, p.stdout, p.stderr, p.returncode)
        return None if fails else json.loads(p.stdout)

    assert upstream("rev-parse", "HEAD") == pin
    assert upstream("ls-tree", "HEAD", "HomebrewFormula").startswith("120000 blob ")
    upstream("rm", "--quiet", "HomebrewFormula")
    upstream("commit", "--quiet", "-m", "Prepare a materializable fixture tree")
    git_head = upstream("rev-parse", "HEAD")
    assert int(upstream("rev-list", "--count", "HEAD")) == 291
    run(top, "git", "import", git, "--branch", "compat-holdout", "--checkout", "--into", native)
    base = run(native, "git", "map", git_head)["native"]
    who = ("--author-name", "Fixture", "--author-email", "fixture@example.invalid")
    before = run(native, "change", "create", "serial", "--description", "fixture",
                 "--from", base)["change"]

    def capture(name, previous, path, suffix, subject):
        file = native / path
        file.write_bytes(file.read_bytes() + suffix)
        return run(native, "change", "revise", name, "--expect", previous,
                   "--path", path, "-m", subject, *who)["revision"]

    first = capture("serial", before["current"]["id"], "README.md", b"\n<!-- Part 1 -->\n", "R1")
    second = capture("serial", first["id"], "Cargo.toml", b"\n# Part 2\n", "R2")
    run(native, "change", "rename", "serial", "revised")
    stale = native / "README.md"
    dirty = stale.read_bytes() + b"\nnot captured\n"
    stale.write_bytes(dirty)

    def expression(query, limit=50):
        row = run(native, "query", query, "--limit", limit)["query"]
        return row["total"], {item["id"] for item in row["commits"]}

    assert expression("range(change_base(revised),change(revised))") == (
        2, {first["proposed"], second["proposed"]})
    assert expression("touches(README.md,range(change_base(revised),change(revised)))") == (
        1, {first["proposed"]})
    assert expression(f'change({before["id"]})') == (1, {second["proposed"]})
    assert expression(f'change_revision({first["id"]})') == (1, {first["proposed"]})
    assert expression(f'bases(change(revised),{base})') == (1, {base})
    total, _ = expression("ancestors(change(revised))", 1)
    assert total == 293
    assert expression("branch:compat-holdout") == (1, {base})
    assert all(row["id"] == first["proposed"]
               for row in run(native, "query", f'{first["proposed"]}')["query"]["commits"])
    run(native, "query", f'change_revision({first["proposed"]})', fails=True)
    run(native, "query", "change(serial)", fails=True)
    assert stale.read_bytes() == dirty
    print(json.dumps({"git_fixture": pin, "base": base, "git_commits": 291,
                      "proposal_ancestry": total, "qualified_captures": 2,
                      "branch_unchanged": True, "uncaptured_bytes_unchanged": True,
                      "wrong_kind_rejected": True}, sort_keys=True))
