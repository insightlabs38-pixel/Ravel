#!/usr/bin/env python3
"""Switch between exact literal native link targets on a real local Git history."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ravel, donor = (Path(p).resolve(strict=True) for p in sys.argv[1:3])
revision = sys.argv[3]


def git(root, *args):
    return subprocess.check_output(["git", "-C", root, *args], timeout=180)


def native(root, *args):
    r = subprocess.run([ravel, "--at", root, "--json", *args], capture_output=True, timeout=300)
    assert r.returncode == 0, r.stderr.decode()
    return json.loads(r.stdout)


assert git(donor, "rev-parse", "refs/heads/main").decode().strip() == revision
path = "HomebrewFormula"
source_link = git(donor, "rev-parse", f"{revision}:{path}").decode().strip()
literal = git(donor, "cat-file", "blob", source_link).decode()
assert literal == "pkg/brew"

with tempfile.TemporaryDirectory(prefix="ravel-real-link-switch-") as tmp:
    base = Path(tmp)
    here = base / "native"
    native(base, "git", "import", donor, "--branch", "main", "--checkout", "--checkout-safe-links",
           "--preserve-signed", "--preserve-encoding", "--preserve-object-tags",
           "--compact-blobs", "--group-metadata", "--into", here)
    native_commit = native(here, "git", "map", revision)["native"]
    old_link = native(here, "git", "map", source_link)["native"]
    assert os.readlink(here / path) == literal
    native(here, "branch", "pinned-link", "--from", f"commit:{native_commit}")
    typed = native(here, "link-record", path, "--target", "README.md", "--branch", "pinned-link",
                   "--expect-native", native_commit, "--expect-link", old_link,
                   "--author-name", "Fixture", "--author-email", "fixture@example.test",
                   "-m", "Retarget the checked link")["link_record"]
    native(here, "switch", "pinned-link")
    assert os.readlink(here / path) == "README.md"
    assert (here / path).read_bytes() == (here / "README.md").read_bytes()
    assert not native(here, "status")["paths"]
    assert not native(here, "diff")["paths"]
    native(here, "switch", "main")
    assert os.readlink(here / path) == literal and (here / path).is_dir()
    assert not native(here, "status")["paths"]
    native(here, "verify", "--deep")
    output = base / "export.git"
    native(here, "git", "export", "--packed", "--into", output)
    assert git(output, "rev-parse", "refs/heads/main").decode().strip() == revision
    assert git(output, "show", f"refs/heads/pinned-link:{path}") == b"README.md"
    assert git(output, "show", f"refs/heads/main:{path}") == literal.encode()
    git(output, "fsck", "--full", "--strict")
    print(json.dumps({"git_input": revision, "path": path, "original_target": literal,
                      "retargeted": "README.md", "retarget_commit": typed["commit"],
                      "clean_switch_both_ways": True, "independent_git_fsck": True}, sort_keys=True))
