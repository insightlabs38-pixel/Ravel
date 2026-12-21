#!/usr/bin/env python3
"""Compare prefix inspection to full verification of real offline binary backups."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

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
    print(json.dumps({
        "source_logical_bytes": first.stat().st_size + second.stat().st_size,
        "repository_prefix_ms": repo_inspect,
        "repository_full_verify_ms": repo_verify,
        "project_prefix_ms": project_inspect,
        "project_full_verify_ms": project_verify,
        "repository": repo,
        "project": layout,
        "full_checked_project_objects": verified_project["objects"],
        "original_sources_offline": True,
    }, sort_keys=True))
