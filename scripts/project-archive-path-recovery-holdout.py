#!/usr/bin/env python3
"""Recover a pinned QOI file from a Project archive with an offline binary owner."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

binary, git_input, executable, scratch_parent = [
    Path(arg).resolve(strict=True) for arg in sys.argv[1:5]
]


def git(*args):
    return subprocess.check_output(["git", "-C", git_input, *args], timeout=60)


def ravel(at, *args):
    completed = subprocess.run(
        [binary, "--json", "--at", at, *args], capture_output=True, timeout=180
    )
    assert not completed.returncode, completed.stderr.decode()
    return json.loads(completed.stdout)


pin = git("rev-parse", "HEAD").decode().strip()
expected = git("show", f"{pin}:qoi.h")
with tempfile.TemporaryDirectory(prefix="ravel-offline-paths-", dir=scratch_parent) as temp:
    root = Path(temp)
    project = root / "project"
    qoi = root / "qoi"
    tool = root / "tool"
    project.mkdir()
    tool.mkdir()
    ravel(root, "git", "import", git_input, "--from-commit", pin, "--preserve-signed", "--preserve-encoding", "--into", qoi)
    ravel(tool, "init")
    shutil.copyfile(executable, tool / "ravel-binary")
    ravel(tool, "add", "ravel-binary")
    ravel(
        tool, "commit", "-m", "Keep independent executable fixture",
        "--author-name", "Fixture", "--author-email", "fixture@example.test"
    )
    ravel(project, "project", "init", "offline-path-holdout")
    for label, source in (("qoi", qoi), ("tool", tool)):
        ravel(project, "project", "component", "add", label, "--repo", source, "--mount", label)
    snapshot = ravel(project, "project", "snapshot", "create")["snapshot"]["id"]
    raw = root / "project.bundle"
    archived = ravel(project, "project", "bundle-refs", "--into", raw)["exchange"]
    for source in (qoi, tool, project):
        shutil.rmtree(source)  # only disposable fixture copies
    start = time.monotonic()
    selected = ravel(
        root, "project", "recover-bundle-paths", raw, "--expect-project", archived["project"],
        "--expect-snapshot", snapshot, "--component", "qoi", "--path", "qoi.h",
        "--byte-budget", "131072", "--into", root / "selected"
    )["project_archive_path_export"]
    path_seconds = time.monotonic() - start
    assert selected["selection"]["snapshot"] == snapshot and not selected["full_archive_verified"]
    assert (root / "selected" / "qoi.h").read_bytes() == expected
    assert list((root / "selected").iterdir()) == [root / "selected" / "qoi.h"]
    start = time.monotonic()
    full = ravel(root, "project", "restore-refs", raw, "--packed", "--into", root / "full")["exchange"]
    full_seconds = time.monotonic() - start
    assert full["snapshot"] == snapshot and full["repositories"] == 2
    ravel(root / "full", "project", "workspace", "create", "restored", "--from", snapshot)
    ravel(root / "full", "project", "workspace", "materialize", "restored", "--into", root / "files")
    assert (root / "files" / "qoi" / "qoi.h").read_bytes() == expected
    assert (root / "files" / "tool" / "ravel-binary").read_bytes() == executable.read_bytes()
    print(json.dumps({
        "source_git_commit": pin, "snapshot": snapshot, "archive_bytes": raw.stat().st_size,
        "verified_path_body_bytes": selected["verified_payload_bytes"],
        "scanned_record_headers": selected["scanned_records"],
        "selected_file_bytes": len(expected), "selected_file_sha256": hashlib.sha256(expected).hexdigest(),
        "path_seconds": path_seconds, "full_restore_seconds": full_seconds,
        "full_restore_objects": full["objects"], "full_restore_body_bytes": full["object_bytes"],
        "exact_source_removed_before_restore": True, "path_matches_git_and_full_restore": True,
    }, sort_keys=True))
