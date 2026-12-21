#!/usr/bin/env python3
"""Verify exact portable Project backups across two installed Ravel versions."""
import argparse
from hashlib import file_digest, sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("v010", type=Path)
p.add_argument("v020", type=Path)
p.add_argument("ravel_git", type=Path)
p.add_argument("ravel_commit")
p.add_argument("qoi_git", type=Path)
p.add_argument("qoi_commit")
a = p.parse_args()
old, new, engine, codec = (x.resolve(strict=True) for x in
                           (a.v010, a.v020, a.ravel_git, a.qoi_git))


def command(*argv):
    result = subprocess.run(argv, capture_output=True, timeout=240)
    if result.returncode:
        raise RuntimeError(f"{list(map(str, argv))}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def call(binary, cwd, *args):
    return json.loads(command(binary, "--at", cwd, "--json", *args))


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


assert command(old, "--version").strip() == b"ravel 0.1.0"
assert command(new, "--version").strip() == b"ravel 0.2.0"

with tempfile.TemporaryDirectory(prefix="ravel-release-cross-archive-") as scratch:
    root = Path(scratch)
    project = root / "original-project"
    project.mkdir()
    call(old, project, "project", "init", "public-fallback-compatibility")
    expected = {}
    owners = []
    for name, source, pin, selected in (("app", engine, a.ravel_commit, "README.md"),
                                        ("codec", codec, a.qoi_commit, "qoi.h")):
        owner = root / name
        owners.append(owner)
        call(old, root, "git", "import", source, "--from-commit", pin, "--into", owner,
             "--preserve-signed", "--compact-blobs", "--group-metadata")
        call(old, project, "project", "component", "add", name, "--repo", owner, "--mount", name)
        expected[f"{name}/{selected}"] = sha256(
            command("git", "-C", source, "show", f"{pin}:{selected}")
        ).hexdigest()
    snapshot = call(old, project, "project", "snapshot", "create")["snapshot"]["id"]
    older, newer = root / "older.rvproject", root / "newer.rvproject"
    args = ("project", "bundle-refs", "--primary", "main", "--include-ref", "main")
    call(old, project, *args, "--into", older)
    call(new, project, *args, "--compact", "--into", newer)
    for original in [project, *owners]:
        original.rename(original.with_name(original.name + "-offline"))
    proof = {}
    for name, archive, binary in (("older_archive_new_reader", older, new),
                                  ("newer_compatibility_archive_old_reader", newer, old)):
        call(binary, root, "project", "verify-bundle-refs", archive)
        recovered = root / name
        call(binary, root, "project", "restore-refs", archive, "--packed", "--into", recovered)
        assert call(binary, recovered, "project", "snapshot", "show")["snapshot"]["id"] == snapshot
        call(binary, recovered, "project", "doctor", snapshot, "--deep")
        call(binary, recovered, "project", "workspace", "create", "independent", "--from", snapshot)
        output = root / (name + "-files")
        selections = [arg for path in expected for arg in ("--select", path)]
        call(binary, recovered, "project", "workspace", "materialize",
             "independent", *selections, "--into", output)
        assert {path: digest(output / path) for path in expected} == expected
        proof[name] = {"archive_bytes": archive.stat().st_size, "archive_sha256": digest(archive),
                       "exact_snapshot_and_selected_contents": True}
    print(json.dumps({
        "v0.1.0": call(old, root, "build-info"),
        "v0.2.0": call(new, root, "build-info"),
        "ravel_git": a.ravel_commit, "qoi_git": a.qoi_commit, "snapshot": snapshot,
        "selected_file_sha256": expected, "source_project_and_component_owners_offline": True,
        "proof": proof,
    }, sort_keys=True))
