#!/usr/bin/env python3
"""Check bounded read-only inspection against real supported and unsupported Git history."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

tool, git, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:]]
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-git-inspect-") as d:
    root = Path(d)
    compat = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
    full = "3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f"
    invoke_git = ["git", "--git-dir", git]
    assert subprocess.check_output([*invoke_git, "rev-parse", "compat-holdout"]).decode().strip() == compat
    assert subprocess.check_output([*invoke_git, "rev-parse", "full-holdout"]).decode().strip() == full

    def source_fingerprint():
        sha = hashlib.sha256()
        for path in sorted(git.rglob("*")):
            if path.is_file() and not path.is_symlink():
                sha.update(str(path.relative_to(git)).encode())
                with path.open("rb") as body:
                    sha.update(hashlib.file_digest(body, "sha256").digest())
        return sha.hexdigest()

    def cli(cmd, branch):
        result = subprocess.run([tool, "--json", "--at", root, "git", cmd, git,
                                 "--branch", branch], capture_output=True,
                                env={**os.environ, "TMPDIR": str(root)})
        return result

    start = source_fingerprint()
    blocked_cmd = cli("inspect", "full-holdout")
    assert blocked_cmd.returncode == 0, blocked_cmd.stderr
    blocked = json.loads(blocked_cmd.stdout)["inspection"]
    assert blocked["result"] == "unsupported_git_metadata", blocked
    assert len(blocked["selected_refs"]) == 1 and blocked["selected_refs"][0]["tip"] == full
    assert blocked["blocker"]["kind"] == "commit"
    assert "signature metadata" in blocked["blocker"]["reason"]
    supported_cmd = cli("inspect", "compat-holdout")
    assert supported_cmd.returncode == 0, supported_cmd.stderr
    supported = json.loads(supported_cmd.stdout)["inspection"]
    assert supported["scope"] == "git_metadata_only"
    assert supported["result"] == "metadata_checks_clear", supported
    assert not supported["native_import_verified"] and not blocked["native_import_verified"]
    assert supported["selected_refs"] == [{"reference": "refs/heads/compat-holdout", "tip": compat}]
    assert not list(root.iterdir()) and source_fingerprint() == start

    verified = cli("check", "compat-holdout")
    assert verified.returncode == 0, verified.stderr
    checked = json.loads(verified.stdout)["check"]
    assert checked["exact_ref_roundtrip"]
    assert checked["selection"]["mapped_objects"] == supported["checked_objects"]
    assert checked["verified_native_objects"]["blobs"] == supported["blob_headers"]
    rejected = cli("check", "full-holdout")
    assert rejected.returncode and blocked["blocker"]["object"].encode() in rejected.stderr
    assert b"signature metadata" in rejected.stderr
    assert not list(root.iterdir()) and source_fingerprint() == start
    print(json.dumps({"compatible_tip": compat, "full_tip": full,
                      "inspected_objects": supported["checked_objects"],
                      "declared_blob_bytes": supported["declared_blob_bytes"],
                      "blob_headers": supported["blob_headers"],
                      "first_blocking_commit": blocked["blocker"]["object"],
                      "full_roundtrip_separately_checked": True,
                      "no_scratch_or_source_writes": True}, sort_keys=True))
