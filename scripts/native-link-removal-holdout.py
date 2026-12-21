#!/usr/bin/env python3
"""Run ordinary link removal against exact real local Git source bytes."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("ravel", type=Path)
    p.add_argument("source", type=Path)
    p.add_argument("pin")
    p.add_argument("link")
    args = p.parse_args()
    binary, donor = args.ravel.resolve(strict=True), args.source.resolve(strict=True)

    def git(repo, *words):
        return subprocess.check_output(["git", "-C", repo, *words], timeout=240)

    def ravel(repo, *words):
        return json.loads(subprocess.check_output([binary, "--at", repo, "--json", *words], timeout=300))

    pin = git(donor, "rev-parse", "--verify", f"{args.pin}^{{commit}}").decode().strip()
    before = git(donor, "ls-tree", "-r", "-z", pin).split(b"\0")[:-1]
    link = args.link.encode()
    rows = [row for row in before if row.split(b"\t", 1)[-1] == link]
    assert len(rows) == 1 and rows[0].startswith(b"120000 blob ")
    with tempfile.TemporaryDirectory(prefix="ravel-native-rm-") as t:
        root = Path(t)
        native, returned = root / "native", root / "returned.git"
        ravel(root, "git", "import", donor, "--from-commit", pin, "--checkout",
              "--checkout-safe-links", "--into", native)
        path = native / args.link
        assert path.is_symlink()
        literal = str(path.readlink())
        target = path.resolve(strict=True)
        owned = ({str(p.relative_to(native)): hashlib.sha256(p.read_bytes()).hexdigest()
                  for p in target.rglob("*") if p.is_file() and not p.is_symlink()}
                 if target.is_dir() else {str(target.relative_to(native)): hashlib.sha256(target.read_bytes()).hexdigest()})
        assert owned
        active = ravel(native, "show", "@")["id"]
        removed = ravel(native, "rm", args.link)
        assert removed["removed"] == [args.link] and removed["worktree"]
        assert not path.exists() and not path.is_symlink()
        assert ravel(native, "show", "@")["id"] == active
        for rel, sha in owned.items():
            assert hashlib.sha256((native / rel).read_bytes()).hexdigest() == sha
        ravel(native, "commit", "-m", "Remove the tracked link only",
              "--author-name", "Fixture", "--author-email", "fixture@example.test")
        algorithm = git(donor, "rev-parse", "--show-object-format").decode().strip()
        ravel(native, "verify", "--deep")
        ravel(native, "git", "export", "--algorithm", algorithm, "--into", returned)
        after = git(returned, "ls-tree", "-r", "-z", "main").split(b"\0")[:-1]
        assert after == [row for row in before if row not in rows]
        assert git(returned, "rev-parse", "main^").decode().strip() == pin
        git(returned, "fsck", "--full", "--strict")
        print(json.dumps({"pinned_source": pin, "link": args.link, "literal_target": literal,
                          "target_files_unchanged": owned, "exact_tree_entries_before": len(before),
                          "exact_tree_entries_after": len(after), "only_link_removed": True,
                          "strict_git_fsck": True, "branch_unchanged_while_staged": True},
                         sort_keys=True))


if __name__ == "__main__":
    main()
