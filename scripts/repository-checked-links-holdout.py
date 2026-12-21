#!/usr/bin/env python3
"""Restore a pinned ripgrep history and live checked links from one offline archive."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("ripgrep_git", type=Path)
p.add_argument("git_tip")
a = p.parse_args()
ravel = a.ravel.resolve(strict=True)
git_src = a.ripgrep_git.resolve(strict=True)


def command(*args, denied=False):
    result = subprocess.run(args, text=True, capture_output=True, timeout=300)
    if denied:
        assert result.returncode != 0, result
        return None
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr}")
    return result.stdout


def rv(at, *args, denied=False):
    text = command(ravel, "--json", "--at", at, *args, denied=denied)
    return None if denied else json.loads(text)


with tempfile.TemporaryDirectory(prefix="ravel-repository-link-recovery-") as temp:
    world = Path(temp)
    git = world / "donor.git"
    shutil.copytree(git_src, git)
    assert command("git", "-C", git, "cat-file", "-t", a.git_tip).strip() == "commit"
    path = "HomebrewFormula"
    expected_target = command("git", "-C", git, "show", f"{a.git_tip}:{path}")
    assert expected_target == "pkg/brew"
    selected = command("git", "-C", git, "ls-tree", "-r", "--name-only", a.git_tip,
                       expected_target).splitlines()
    assert selected
    owner = world / "active"
    rv(world, "git", "import", git, "--from-commit", a.git_tip, "--checkout",
       "--checkout-safe-links", "--into", owner)
    source = rv(owner, "show", "@")["id"]
    owner_status = rv(owner, "status", "--tracked-only")
    assert not owner_status["paths"]
    archive = world / "ripgrep.ravel"
    recorded = rv(owner, "bundle", "write-refs", "--compact", "--into", archive)["archive"]
    owner.rename(world / "active-offline")
    git.rename(world / "donor-offline")
    refused = world / "no-links-policy"
    rv(world, "bundle", "restore-refs", archive, "--checkout", "--into", refused, denied=True)
    assert not refused.exists()
    known = {}
    for profile in ("loose", "packed"):
        restored = world / profile
        opts = ["--packed"] if profile == "packed" else []
        result = rv(world, "bundle", "restore-refs", archive, "--checkout", "--checkout-safe-links",
                    *opts, "--into", restored)
        assert result["archive"] == recorded
        assert result["checkout"]["commit"] == source
        assert result["checked_links"] == 1
        assert (restored / path).is_symlink()
        assert Path(os.readlink(restored / path)).as_posix() == expected_target
        expected_files = [(name, hashlib.sha256((restored / name).read_bytes()).hexdigest())
                          for name in selected]
        actual_files = [(name, hashlib.sha256(
            (restored / path / Path(name).relative_to(expected_target)).read_bytes()
        ).hexdigest()) for name in selected]
        assert actual_files == expected_files
        assert not rv(restored, "status", "--tracked-only")["paths"]
        rv(restored, "verify", "--deep")
        exported = world / f"{profile}-exact.git"
        rv(restored, "git", "export", "--packed", "--into", exported)
        ancestry = command("git", "-C", exported, "rev-list", "--count", "HEAD").strip()
        assert command("git", "-C", exported, "rev-parse", "HEAD").strip() == a.git_tip
        command("git", "-C", exported, "fsck", "--full", "--strict")
        known[profile] = {"commit_count": int(ancestry), "clean_typed_checkout": True,
                          "exact_git_tip_and_strict_fsck": True}
    print(json.dumps({
        "source_git_tip": a.git_tip, "source_native_commit": source,
        "link_path": path, "link_target": expected_target,
        "checked_referent_files": selected, "archive_bytes": archive.stat().st_size,
        "named_refs": recorded["refs"], "archive_objects": recorded["objects"],
        "original_native_owner_and_disposable_git_donor_offline": True,
        "ordinary_checkout_refused_without_publication": True, "restore_profiles": known,
    }, sort_keys=True))
