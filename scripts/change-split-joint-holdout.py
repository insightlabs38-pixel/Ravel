#!/usr/bin/env python3
"""Compare native two-root Change splits with real Git history and tiny controls."""
import argparse
import csv
import hashlib
import json
import resource
import subprocess
import sys
import tempfile
import time
from pathlib import Path

AUTHOR = ("--author-name", "Split Fixture", "--author-email", "split@example.test")


def child_cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def call(binary, location, *argv):
    proc = subprocess.run([binary, "--at", str(location), "--json", *argv],
                          check=False, capture_output=True)
    if proc.returncode:
        raise RuntimeError((argv, proc.stdout.decode(), proc.stderr.decode(), proc.returncode))
    return json.loads(proc.stdout)


def fixture(root, stock, source, revision, kind):
    repo = root / "native"
    paths = ("src/project_bisect.rs", "Cargo.toml") if kind != "tiny" else ("code", "notes")
    if kind == "tiny":
        repo.mkdir()
        call(stock, repo, "init")
        for path in paths:
            (repo / path).write_text("baseline\n")
        call(stock, repo, "add", *paths)
        call(stock, repo, "commit", "-m", "Tiny base", *AUTHOR)
    else:
        git = root / "input.git"
        subprocess.run(["git", "clone", "-q", "--bare", "--no-local", "--no-tags",
                        "--single-branch", "-b", "develop", source, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", revision], check=True)
        call(stock, root, "git", "import", git, "--branch", "develop", "--checkout", "--into", repo)
        baseline = call(stock, repo, "verify", "--deep")["verification"]["objects"]
        assert baseline["commits"] > 200, baseline
    before = call(stock, repo, "show", "@")
    call(stock, repo, "change", "create", "origin", "--description", "Independent fixture edits")
    bits = {}
    for path in paths:
        p = repo / path
        start = p.read_bytes()
        if kind == "hunks" and path == paths[0]:
            lines = start.splitlines(keepends=True)
            assert len(lines) > 210
            p.write_bytes(b"".join(lines[:45] + [b"// First distinct source edit.\n"]
                                    + lines[45:195] + [b"// Second distinct source edit.\n"] + lines[195:]))
        else:
            p.write_bytes(start + b"\n# Checked fixture edit\n")
        bits[path] = p.read_bytes()
    frozen = call(stock, repo, "change", "revise", "origin", "--path", paths[0],
                  "--path", paths[1], "-m", "Frozen fixture proposal", *AUTHOR)["revision"]
    options = ("--path", paths[0])
    if kind == "hunks":
        hunks = call(stock, repo, "change", "hunks", frozen["id"], paths[0])["plan"]["hunks"]
        assert len(hunks) == 2
        options = ("--hunk-file", paths[0], "--hunk", hunks[0]["id"])
    return repo, before, frozen, options, bits


def cell(binary, repo, frozen, options, name):
    start_cpu = child_cpu()
    start_time = time.monotonic()
    result = call(binary, repo, "change", "split", "origin", "--revision", frozen["id"],
                  "--first", name + "-a", "--remainder", name + "-b", *options, *AUTHOR)["split"]
    ms, cpu = (time.monotonic() - start_time) * 1000, (child_cpu() - start_cpu) * 1000
    trees = []
    for key, suffix in (("first", "-a"), ("remainder", "-b")):
        revision = result[key]["current"]
        readback = call(binary, repo, "change", "show", name + suffix)["change"]["current"]
        assert readback["id"] == revision["id"]
        source = call(binary, repo, "change", "source", name + suffix)["source"]
        assert source["revision"] == frozen["id"]
        commit = call(binary, repo, "show", revision["proposed"])
        assert commit["parents"] == [frozen["base"]], commit
        trees.append(commit["root"])
    assert len(set(trees)) == 2
    return ms, cpu, hashlib.sha256("\n".join(trees).encode()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for p in ("stock", "candidate", "source", "scratch"):
        parser.add_argument(p, type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("revision")
    parser.add_argument("--rounds", type=int, default=12)
    a = parser.parse_args()
    writer = csv.writer(sys.stdout)
    writer.writerow("family round mode wall_ms cpu_ms exact_tree_sha256".split())
    for family in ("file", "hunks", "tiny"):
        with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-split-bench-") as scratch:
            repo, before, frozen, options, bits = fixture(Path(scratch), a.stock, a.source, a.revision, family)
            for i in range(a.rounds):
                arms = [("before", a.stock), ("after", a.candidate)]
                if i % 2:
                    arms.reverse()
                rows = [
                    (family, i, mode, *cell(binary, repo, frozen, options, f"r-{i}-{mode[0]}"))
                    for mode, binary in arms
                ]
                assert rows[0][-1] == rows[1][-1], rows
                writer.writerows(rows)
                sys.stdout.flush()
            assert call(a.stock, repo, "show", "@") == before
            assert call(a.stock, repo, "change", "show", "origin")["change"]["current"]["id"] == frozen["id"]
            assert all((repo / path).read_bytes() == value for path, value in bits.items())
            verification = call(a.candidate, repo, "verify", "--deep")["verification"]
            assert verification["pending_worktree"] is None and verification["staged"] == 0


if __name__ == "__main__":
    main()
