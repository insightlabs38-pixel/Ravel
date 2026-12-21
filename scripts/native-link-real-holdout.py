#!/usr/bin/env python3
"""Add a native inactive-branch link and preserve exact real Git ancestry."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

binary, donor = [Path(value).resolve(strict=True) for value in sys.argv[1:3]]
branch, target = sys.argv[3:]
link = "ravel-reviewed-link"


def git(at, *args):
    return subprocess.check_output(["git", "-C", at, *args], timeout=120).decode().strip()


def ravel(at, *args):
    result = subprocess.run([binary, "--json", "--at", at, *args], capture_output=True, timeout=180)
    assert not result.returncode, result.stderr.decode()
    return json.loads(result.stdout)


original = git(donor, "rev-parse", f"refs/heads/{branch}")
algorithm = git(donor, "rev-parse", "--show-object-format")
assert git(donor, "ls-tree", original, target).split()[0] in ("100644", "100755")
with tempfile.TemporaryDirectory(prefix="ravel-native-link-") as scratch:
    path = Path(scratch)
    repo, output = path / "native", path / "fresh-git"
    ravel(path, "git", "import", donor, "--branch", branch, "--preserve-signed",
          "--preserve-gitlinks", "--preserve-encoding", "--compact-blobs", "--group-metadata", "--into", repo)
    baseline = ravel(repo, "branch", "link-review")["tip"]
    before = ravel(repo, "status")
    recorded = ravel(repo, "link-record", link, "--target", target, "--branch", "link-review",
                     "--expect-native", baseline, "--expect-absent", "-m", "Record an offline symbolic link",
                     "--author-name", "Fixture", "--author-email", "fixture@example.test")["link_record"]
    assert recorded["resolved_target"] == target and not (repo / link).exists()
    assert ravel(repo, "status") == before
    ravel(repo, "verify", "--revision", "link-review", "--deep")
    ravel(repo, "git", "export", "--from", "link-review", "--branch", "review",
          "--algorithm", algorithm, "--packed", "--into", output)
    review = git(output, "rev-parse", "refs/heads/review")
    assert git(output, "rev-parse", "refs/heads/review^") == original
    pair = git(output, "diff-tree", "--no-commit-id", "--name-status", "-r", original, review).splitlines()
    assert pair == [f"A\t{link}"], pair
    assert git(output, "ls-tree", review, link).split()[0] == "120000"
    assert git(output, "show", f"{review}:{link}") == target
    git(output, "fsck", "--strict")
    assert git(donor, "rev-parse", f"refs/heads/{branch}") == original
    count = len(git(output, "rev-list", "--objects", "refs/heads/review").splitlines())
    print(json.dumps({"algorithm":algorithm,"donor_ref":branch,"exact_original_parent":original,
                      "new_link_only":True,"native_record":recorded,"strict_git_objects":count,
                      "review_git_commit":review,"worktree_and_donor_unchanged":True},sort_keys=True))
