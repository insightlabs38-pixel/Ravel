#!/usr/bin/env python3
"""Compare prefix inspection to full verification of real offline binary backups."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

if len(sys.argv) not in (4, 5):
    raise SystemExit("Usage: native-archive-inspection-holdout.py RAVEL FIRST_BINARY SECOND_BINARY [REAL_GIT_DONOR]")
tool, first, second = [Path(x).resolve(strict=True) for x in sys.argv[1:4]]
assert first.stat().st_size + second.stat().st_size > 64 << 20


def ravel(at, *args):
    started = time.monotonic_ns()
    output = subprocess.run([tool, "--json", "--at", at, *args], capture_output=True, timeout=120)
    assert not output.returncode, output.stderr.decode()
    return json.loads(output.stdout), (time.monotonic_ns() - started) // 1_000_000


with tempfile.TemporaryDirectory(prefix="ravel-inspect-archive-") as scratch:
    root = Path(scratch)
    observer, project = (root / label for label in ("observer", "project"))
    observer.mkdir()
    project.mkdir()
    ravel(project, "project", "init", "real-archive-inspection")
    sources = []
    for name, source in (("engine", first), ("independent", second)):
        repo = root / name
        sources.append(repo)
        repo.mkdir()
        ravel(repo, "init")
        shutil.copyfile(source, repo / "engine")
        ravel(repo, "add", "engine")
        ravel(repo, "commit", "-m", "Pin an independently packaged native executable",
              "--author-name", "Fixture", "--author-email", "fixture@example.test")
        ravel(project, "project", "component", "add", name, "--repo", repo, "--mount", name)
    ravel(sources[0], "branch", "recovery")
    repo_pack, project_pack = (root / label for label in ("named-refs.rva", "project-refs.rvp"))
    ravel(sources[0], "bundle", "write-refs", "--into", repo_pack)
    snapshot, _ = ravel(project, "project", "snapshot", "create")
    snap_id = snapshot["snapshot"]["id"]
    ravel(project, "project", "bundle-refs", "--primary", "main", "--compact",
                             "--into", project_pack)
    for src in [*sources, project]:
        src.rename(root / (src.name + "-offline"))
    solo, repo_inspect = ravel(observer, "bundle", "inspect-refs", repo_pack)
    combined, project_inspect = ravel(observer, "project", "inspect-bundle", project_pack)
    repo = solo["repository_archive_inspection"]
    layout = combined["project_archive_inspection"]
    assert repo["encoded_archive_bytes"] == repo_pack.stat().st_size
    assert layout["encoded_archive_bytes"] == project_pack.stat().st_size
    assert not repo["payload_verified"] and not layout["payload_verified"]
    assert not repo["compact"] and layout["compact"]
    assert layout["repositories"] == 2 and layout["snapshot"] == snap_id
    assert not list(observer.iterdir())
    checked_repo_row, repo_stream_ms = ravel(observer, "bundle", "check-refs", repo_pack)
    checked_project_row, project_stream_ms = ravel(observer, "project", "check-bundle", project_pack)
    checked_repo = checked_repo_row["repository_archive_stream_check"]
    checked_project = checked_project_row["project_archive_stream_check"]
    assert not checked_repo["restore_rehearsed"] and not checked_project["restore_rehearsed"]
    assert not list(observer.iterdir())
    verified_repo, repo_verify = ravel(observer, "bundle", "verify-refs", repo_pack, "--packed")
    verified_project, project_verify = ravel(observer, "project", "verify-bundle-refs", project_pack, "--packed")
    # Compare independently checked identities rather than trusting the prefix
    # as a verified result.
    verified_repo = verified_repo["archive"]
    verified_project = verified_project["exchange"]
    assert verified_repo["objects"] == repo["declared_objects"]
    assert verified_repo["repository"] == repo["repository"]
    assert verified_project["snapshots"] == layout["snapshots"]
    assert verified_project["repositories"] == layout["repositories"]
    assert verified_project["snapshot"] == snap_id
    assert checked_repo["archive"] == verified_repo
    assert all(checked_project["archive"][field] == verified_project[field]
               for field in ("project", "snapshot", "snapshots", "repositories", "objects",
                             "object_bytes", "primary_ref", "refs"))
    print(json.dumps({
        "source_logical_bytes": first.stat().st_size + second.stat().st_size,
        "repository_prefix_ms": repo_inspect,
        "repository_full_verify_ms": repo_verify,
        "project_prefix_ms": project_inspect,
        "project_full_verify_ms": project_verify,
        "repository_stream_check_ms": repo_stream_ms,
        "project_stream_check_ms": project_stream_ms,
        "repository_stream_retained_metadata_bytes": checked_repo["retained_metadata_bytes"],
        "project_peak_stream_retained_metadata_bytes": checked_project["peak_retained_record_metadata_bytes"],
        "record_checks_equal_to_independent_restores": True,
        "repository": repo,
        "project": layout,
        "full_checked_project_objects": verified_project["objects"],
        "original_sources_offline": True,
    }, sort_keys=True))

if len(sys.argv) == 5:
    donor = Path(sys.argv[4]).resolve(strict=True)
    branch = subprocess.check_output(
        ["git", "-C", donor, "symbolic-ref", "--short", "HEAD"], text=True
    ).strip()
    tip = subprocess.check_output(["git", "-C", donor, "rev-parse", "HEAD"], text=True).strip()
    with tempfile.TemporaryDirectory(prefix="ravel-stream-real-history-") as tmp:
        root = Path(tmp)
        native, archive = root / "history", root / "history.rva"
        ravel(root, "git", "import", donor, "--branch", branch, "--preserve-signed",
              "--preserve-gitlinks", "--preserve-encoding", "--compact-blobs",
              "--group-metadata", "--into", native)
        ravel(native, "bundle", "write-refs", "--compact", "--into", archive)
        native.rename(root / "history-offline")
        one, elapsed = ravel(root, "bundle", "check-refs", archive)
        one = one["repository_archive_stream_check"]
        bounded, _ = ravel(root, "bundle", "check-refs", archive,
                           "--metadata-budget", str(one["retained_metadata_bytes"]))
        assert one == bounded["repository_archive_stream_check"]
        checked, verify = ravel(root, "bundle", "verify-refs", archive, "--packed")
        assert checked["archive"] == one["archive"] and not one["restore_rehearsed"]
        assert subprocess.check_output(
            ["git", "-C", donor, "rev-parse", "HEAD"], text=True
        ).strip() == tip
        print(json.dumps({"real_git_source": tip, "checked_history_objects": one["archive"]["objects"],
                          "retained_record_metadata_bytes": one["retained_metadata_bytes"],
                          "archive_bytes": archive.stat().st_size, "stream_check_ms": elapsed,
                          "independent_packed_rehearsal_ms": verify,
                          "archive_matches_independent_packed_rehearsal": True}, sort_keys=True))
