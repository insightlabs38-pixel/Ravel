#!/usr/bin/env python3
"""Compare exact directory-move composition with Git on a real pinned subtree."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary", type=Path)
    p.add_argument("git_donor", type=Path)
    p.add_argument("pin")
    p.add_argument("directory")
    p.add_argument("--format", choices=("sha1", "sha256"), default="sha1")
    a = p.parse_args()
    binary, donor = a.binary.resolve(strict=True), a.git_donor.resolve(strict=True)
    old = a.directory.rstrip("/")
    new = "migration/" + old
    fixture = b"Documentation added concurrently while the directory moved.\n"
    env = dict(os.environ, RAVEL_AUTHOR_NAME="Ravel test", RAVEL_AUTHOR_EMAIL="ravel@example.test",
               GIT_AUTHOR_NAME="Ravel test", GIT_AUTHOR_EMAIL="ravel@example.test",
               GIT_COMMITTER_NAME="Ravel test", GIT_COMMITTER_EMAIL="ravel@example.test")

    def run(cwd, *args):
        return subprocess.check_output(args, cwd=cwd, env=env, timeout=120)

    def source(*args):
        return run(donor, "git", *args)

    pin = source("rev-parse", "--verify", f"{a.pin}^{{commit}}").decode().strip()
    leaves = {}
    objects = set()
    for row in source("ls-tree", "-rz", pin, "--", old).split(b"\0"):
        if not row:
            continue
        header, path = row.split(b"\t", 1)
        mode, kind, oid = header.decode().split()
        name = path.decode()
        if kind != "blob" or mode not in {"100644", "100755"} or oid in objects:
            raise ValueError("select a directory of unique, ordinary donor leaves")
        if not name.startswith(old + "/") or ".." in Path(name).parts or Path(name).is_absolute():
            raise ValueError("unexpected donor path")
        objects.add(oid)
        leaves[name] = (mode, source("cat-file", "blob", oid))
    assert len(leaves) >= 2
    added = old + "/ravel-migration-example.txt"
    dest = new + "/ravel-migration-example.txt"
    assert added not in leaves

    with tempfile.TemporaryDirectory(prefix="ravel-directory-move-") as t:
        root = Path(t)
        g, r = root / "git", root / "ravel"
        g.mkdir()
        r.mkdir()

        def git(*args):
            return run(g, "git", *args)

        def native(*args):
            return json.loads(run(r, str(binary), "--json", *args))

        native("init")
        git("init", "-q", "-b", "base", "--object-format=" + a.format)
        for name, (mode, data) in leaves.items():
            for repo in (r, g):
                path = repo / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
                path.chmod(int(mode[-3:], 8))
        native("add", "--recursive", old)
        native("commit", "-m", "Unchanged upstream layout")
        branch_before = native("branch")
        git("add", "--", old)
        git("commit", "-qm", "Unchanged upstream layout")
        git("switch", "-qc", "moving")
        native("change", "create", "moving", "--description", "Move the exact subtree")
        native("change", "create", "writing", "--description", "Add documentation during the move")
        changes = []
        for name in leaves:
            changes += ["--remove", name, "--path", "migration/" + name]
        for repo in (r, g):
            (repo / new).parent.mkdir(parents=True)
            (repo / old).rename(repo / new)
        moved = native("change", "revise", "moving", "-m", "Move the subtree", *changes)["revision"]["id"]
        git("add", "-A")
        git("commit", "-qm", "Move the subtree")
        (r / new).rename(r / old)
        for empty in (r / new).parents:
            if empty == r:
                break
            empty.rmdir()
        git("switch", "-qc", "writing", "base")
        for repo in (r, g):
            (repo / added).write_bytes(fixture)
        wrote = native("change", "revise", "writing", "--path", added, "-m", "Add documentation")["revision"]["id"]
        git("add", "--", added)
        git("commit", "-qm", "Add documentation")
        git_tree = git("-c", "merge.directoryRenames=true", "merge-tree", "--write-tree",
                       "moving", "writing").decode().strip()
        git_paths = git("ls-tree", "-rz", git_tree).split(b"\0")
        expected = {"migration/" + path: item for path, item in leaves.items()}
        expected[dest] = ("100644", fixture)
        actual = {}
        for row in git_paths:
            if row:
                header, name = row.split(b"\t", 1)
                mode, _, oid = header.decode().split()
                actual[name.decode()] = (mode, git("cat-file", "blob", oid))
        assert actual == expected

        commits = []
        for name, left, right in [("joined", moved, wrote), ("reversed", wrote, moved)]:
            result = native("change", "combine", left, right, "--into", name, "--merge-content")
            commits.append(result["combined"]["change"]["current"]["proposed"])
        assert native("branch") == branch_before
        assert (r / added).read_bytes() == fixture and not (r / new).exists()
        native("verify", "--deep")
        for index, commit in enumerate(commits):
            name = f"proof-{index}"
            native("branch", name, "--from", "commit:" + commit)
        (r / added).unlink()
        for index in range(len(commits)):
            native("switch", f"proof-{index}")
            actual = {p.relative_to(r).as_posix(): (
                "100755" if p.stat().st_mode & stat.S_IXUSR else "100644", p.read_bytes()
            ) for p in (r / new).rglob("*") if p.is_file()}
            assert actual == expected
            assert not any(p.is_file() for p in (r / old).rglob("*"))
        print(json.dumps({"source": pin, "subtree": old, "source_leaves": len(leaves),
                          "git_format": a.format, "git_version": git("--version").decode().strip(),
                          "git_merge_tree": git_tree, "native_proposals": commits,
                          "exact_git_and_native_tree": True, "both_operand_orders": True,
                          "independent_worktree_preserved_until_explicit_switch": True,
                          "concurrent_file_sha256": hashlib.sha256(fixture).hexdigest()}, sort_keys=True))


if __name__ == "__main__":
    main()
