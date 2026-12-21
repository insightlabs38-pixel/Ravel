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
ap.add_argument("--incremental", action="store_true",
                help="hand off a complete base and two incremental bundles instead of a full tip bundle")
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
        donor_args = []
        capsule_files = [output]
        if a.incremental:
            seed, mid = [git(clone, "rev-parse", pin + distance).decode().strip()
                         for distance in ("~32", "~12")]
            base, next_part = top / "base.bundle", top / "next.bundle"
            git(clone, "update-ref", "refs/heads/seed-only", seed)
            git(clone, "update-ref", "refs/heads/bridge-only", mid)
            git(clone, "bundle", "create", "--version=" + wire, str(base), "refs/heads/seed-only")
            git(clone, "bundle", "create", "--version=" + wire, str(next_part),
                "refs/heads/bridge-only", "^" + seed)
            git(clone, "bundle", "create", "--version=" + wire, str(output), branch, "^" + mid)
            donor_args = ["--base-bundle", base, "--base-bundle", next_part]
            capsule_files.extend([base, next_part])
        else:
            git(clone, "bundle", "create", "--version=" + wire, str(output), branch)
        clone.rename(top / "provisioner-offline")
        receiver = top / "native"
        receipt = cli(top, "git", "import-bundle", output, "--branch", "holdout",
                      "--expect-git", pin, "--into", receiver, *donor_args)["git_bundle_import"]
        if a.incremental:
            assert receipt["prerequisites"] == [mid]
            assert [row["prerequisites"] for row in receipt["base_bundles"]] == [[], [seed]]
            assert [row["stored_bytes"] for row in receipt["base_bundles"]] == [
                p.stat().st_size for p in capsule_files[1:]]
        assert receipt["exact_git_commit"] == pin
        assert receipt["bundle_bytes"] == output.stat().st_size
        for path in capsule_files:
            path.rename(path.with_suffix(".offline"))
        native = cli(receiver, "verify", "--deep")
        reverse = top / "reverse"
        cli(receiver, "git", "export", "--algorithm", algorithm, "--packed", "--into", reverse)
        assert git(reverse, "rev-parse", "HEAD").decode().strip() == pin
        assert git(reverse, "for-each-ref", "--format=%(refname)") == b"refs/heads/main\n"
        assert git(reverse, "rev-list", "--topo-order", "--parents", "HEAD") == ancestry
        git(reverse, "fsck", "--full", "--strict")
        results.append({"algorithm": algorithm, "bundle_version": int(wire), "git_tip": pin,
                        "git_commits": len(ancestry.splitlines()),
                        "exact_ancestry_digest_sha256": hashlib.sha256(ancestry).hexdigest(),
                        "native_verification": native, "bundle_bytes": receipt["bundle_bytes"],
                        "packed_objects": receipt["packed_objects"],
                        "base_bundle_receipts": receipt.get("base_bundles", []),
                        "incremental_tip_prerequisites": receipt.get("prerequisites", []),
                        "bundle_and_provisioner_offline": True, "strict_git_fsck": True})
print(json.dumps({"verified": results}, sort_keys=True))
