#!/usr/bin/env python3
"""Verify an ordinary signed Git migration without trusting signature bytes."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("ravel", type=Path)
    p.add_argument("source", type=Path, help="a local Git store with the intended refs")
    p.add_argument("branch")
    p.add_argument("expected_signed", type=int)
    args = p.parse_args()
    binary = args.ravel.resolve(strict=True)
    source = args.source.resolve(strict=True)

    def git(repo, *words, input=None):
        return subprocess.check_output(["git", "-C", repo, *words], input=input, timeout=300)

    def cli(repo, *words):
        result = subprocess.run([binary, "--json", "--at", repo, *words],
                                capture_output=True, timeout=360)
        if result.returncode:
            raise RuntimeError(result.stderr.decode(errors="replace"))
        return json.loads(result.stdout)

    algorithm = git(source, "rev-parse", "--show-object-format").decode().strip()
    head = git(source, "rev-parse", "--verify", f"refs/heads/{args.branch}").strip()
    ancestry = git(source, "rev-list", "--parents", head)
    ids = b"".join(row.split(b" ", 1)[0] + b"\n" for row in ancestry.splitlines())
    original = git(source, "cat-file", "--batch", input=ids)
    with tempfile.TemporaryDirectory(prefix="ravel-ordinary-metadata-") as t:
        root = Path(t)
        native = root / "native"
        inspection = cli(root, "git", "inspect", source, "--branch", args.branch)["inspection"]
        assert inspection["result"] == "metadata_checks_clear" and not inspection["native_import_verified"]
        rehearsal = cli(root, "git", "check", source, "--branch", args.branch)["check"]
        assert rehearsal["exact_ref_roundtrip"]
        assert rehearsal["selection"]["preserved_signed_commits"] == args.expected_signed
        imported = cli(root, "git", "import", source, "--branch", args.branch, "--into", native)["import"]
        assert imported["preserved_signed_commits"] == args.expected_signed
        checked = cli(native, "verify", "--deep")["verification"]
        refused = root / "strict"
        strict = subprocess.run([binary, "--at", root, "git", "import", source,
                                 "--branch", args.branch, "--strict-metadata", "--into", refused],
                                capture_output=True, timeout=360)
        assert strict.returncode and not refused.exists() and b"signature metadata" in strict.stderr
        into = root / "returned.git"
        cli(native, "git", "export", "--algorithm", algorithm, "--into", into)
        assert git(into, "rev-parse", "--verify", f"refs/heads/{args.branch}").strip() == head
        assert git(into, "rev-list", "--parents", head) == ancestry
        assert git(into, "cat-file", "--batch", input=ids) == original
        git(into, "fsck", "--full", "--strict")
        print(json.dumps({"algorithm": algorithm, "git_tip": head.decode(),
                          "native_counts": checked["objects"],
                          "signed_commit_witnesses_preserved": args.expected_signed,
                          "raw_commits_sha256": hashlib.sha256(original).hexdigest(),
                          "ordered_ancestry_sha256": hashlib.sha256(ancestry).hexdigest(),
                          "commit_objects_byte_identical": len(ids.splitlines()),
                          "strict_git_fsck": True, "strict_profile_refused_before_publication": True},
                         sort_keys=True))


if __name__ == "__main__":
    main()
