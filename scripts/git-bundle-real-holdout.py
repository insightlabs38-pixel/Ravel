#!/usr/bin/env python3
"""Migrate independently pinned SHA-1 and SHA-256 Git bundles offline."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("ravel", type=Path)
ap.add_argument("sha1_repository", type=Path)
ap.add_argument("sha1_commit")
ap.add_argument("sha256_repository", type=Path)
ap.add_argument("sha256_commit")
a = ap.parse_args()
ravel = a.ravel.resolve(strict=True)


def git(root, *args):
    return subprocess.check_output(["git", "-C", root, *args], timeout=180)


def cli(root, *args):
    proc = subprocess.run([ravel, "--json", "--at", root, *args],
                          capture_output=True, timeout=300)
    if proc.returncode:
        raise RuntimeError(f"{args!r}: {proc.stderr.decode(errors='replace')}")
    return json.loads(proc.stdout)


results = []
for algorithm, source, pin, wire in (
    ("sha1", a.sha1_repository.resolve(strict=True), a.sha1_commit, "2"),
    ("sha256", a.sha256_repository.resolve(strict=True), a.sha256_commit, "3"),
):
    with tempfile.TemporaryDirectory(prefix="ravel-git-bundle-real-") as temporary:
        top = Path(temporary)
        clone = top / "provisioner"
        git(top, "clone", "--bare", "--no-local", str(source), str(clone))
        git(clone, "update-ref", "refs/heads/holdout", pin)
        branch = "refs/heads/holdout"
        ancestry = git(clone, "rev-list", "--topo-order", "--parents", branch)
        output = top / "source.bundle"
        git(clone, "bundle", "create", "--version=" + wire, str(output), branch)
        clone.rename(top / "provisioner-offline")
        receiver = top / "native"
        receipt = cli(top, "git", "import-bundle", output, "--branch", "holdout",
                      "--expect-git", pin, "--into", receiver)["git_bundle_import"]
        assert receipt["exact_git_commit"] == pin
        assert receipt["bundle_bytes"] == output.stat().st_size
        output.rename(top / "bundle-offline")
        native = cli(receiver, "verify", "--deep")
        reverse = top / "reverse"
        cli(receiver, "git", "export", "--algorithm", algorithm, "--packed", "--into", reverse)
        assert git(reverse, "rev-parse", "HEAD").decode().strip() == pin
        assert git(reverse, "rev-list", "--topo-order", "--parents", "HEAD") == ancestry
        git(reverse, "fsck", "--full", "--strict")
        results.append({"algorithm": algorithm, "bundle_version": int(wire), "git_tip": pin,
                        "git_commits": len(ancestry.splitlines()),
                        "exact_ancestry_digest_sha256": hashlib.sha256(ancestry).hexdigest(),
                        "native_verification": native, "bundle_bytes": receipt["bundle_bytes"],
                        "packed_objects": receipt["packed_objects"],
                        "bundle_and_provisioner_offline": True, "strict_git_fsck": True})
print(json.dumps({"verified": results}, sort_keys=True))
