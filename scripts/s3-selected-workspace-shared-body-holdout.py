#!/usr/bin/env python3
"""Measure duplicate selected Blob bodies on a disposable real RustFS bank."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("before", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("qoi_git", type=Path)
p.add_argument("qoi_commit")
p.add_argument("package", type=Path)
a = p.parse_args()
before, candidate, qoi, package = (
    x.resolve(strict=True) for x in (a.before, a.candidate, a.qoi_git, a.package)
)
assert sha256(before.read_bytes()).digest() != sha256(candidate.read_bytes()).digest()
endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
bound = urlsplit(endpoint)
assert bound.scheme == "http" and bound.hostname in ("localhost", "127.0.0.1")
bucket = os.environ["RAVEL_S3_TEST_BUCKET"]


def run(binary, here, *args):
    result = subprocess.run(
        [binary, "--json", "--at", here, *args], capture_output=True, timeout=300
    )
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-selected-reuse-") as directory:
    root = Path(directory)
    project, consumer = root / "project", root / "consumer"
    project.mkdir()
    consumer.mkdir()
    run(candidate, project, "project", "init", "shared-release-inputs")
    release = package.read_bytes()
    other = bytearray(release)
    other[-12] ^= 1
    sizes = {"qoi": release, "builder": release, "different": other}
    name = "input.tar.gz"
    paths = tuple(f"{owner}/{name}" for owner in sizes)
    for owner, body in sizes.items():
        repo = root / owner
        if owner == "qoi":
            run(candidate, root, "git", "import", qoi, "--from-commit", a.qoi_commit,
                "--compact-blobs", "--group-metadata", "--checkout", "--into", repo)
        else:
            repo.mkdir()
            run(candidate, repo, "init")
        (repo / name).write_bytes(body)
        run(candidate, repo, "add", name)
        run(candidate, repo, "commit", "-m", "Retain a distinct exact build input",
            "--author-name", "Fixture", "--author-email", "fixture@example.test")
        run(candidate, project, "project", "component", "add", owner, "--repo", repo, "--mount", owner)
    project_id = run(candidate, project, "project", "show")["project"]["id"]
    snapshot = run(candidate, project, "project", "snapshot", "create")["snapshot"]["id"]
    remote = ("remote", "s3", "--endpoint", endpoint, "--region", "us-east-1",
              "--bucket", bucket, "--prefix", root.name)
    run(candidate, project, *remote, "init")
    run(candidate, project, *remote, "project-push", "--from", snapshot, "--paged-bank")
    for item in (project, *(root / owner for owner in sizes)):
        item.rename(item.with_name(item.name + "-offline"))
    manifest = root / "selected.txt"
    manifest.write_text("\n".join(reversed(paths)), encoding="utf-8")
    result = []
    common = None
    for index, arm in enumerate(("before", "paths", "manifest", "before", "manifest", "paths")):
        binary = before if arm == "before" else candidate
        scope = ("--paths-from", manifest) if arm == "manifest" else tuple(
            arg for path in paths for arg in ("--select", path))
        destination = root / f"result-{index}"
        start = time.monotonic_ns()
        read = run(binary, consumer, *remote, "project-export-workspace", "--project", project_id,
                   "--expect-snapshot", snapshot, *scope, "--into", destination)
        elapsed = (time.monotonic_ns() - start) // 1_000_000
        proof = read["workspace_export"]
        assert proof["snapshot"] == snapshot and len(proof["components"]) == len(paths)
        proof = (proof["source_content"], proof["components"], read["transferred_descriptor_bytes"])
        if common is None:
            common = proof
        assert common == proof
        blobs = []
        for owner, expected in sizes.items():
            file = destination / owner / name
            assert file.read_bytes() == expected
            stat = file.stat()
            blobs.append((stat.st_dev, stat.st_ino))
        assert len(set(blobs)) == len(blobs)
        assert sorted(file.relative_to(destination).as_posix()
                      for file in destination.rglob("*") if file.is_file()) == sorted(paths)
        result.append({"arm": arm, "transferred_object_bytes": read["transferred_object_bytes"],
                       "transferred_descriptor_bytes": read["transferred_descriptor_bytes"],
                       "elapsed_ms": elapsed})
        shutil.rmtree(destination)
    previous = {row["transferred_object_bytes"] for row in result if row["arm"] == "before"}
    saved = {row["transferred_object_bytes"] for row in result if row["arm"] != "before"}
    assert len(previous) == len(saved) == 1 and previous.pop() - saved.pop() == len(release)

    # Distinct selected bodies must not trigger a false reuse.
    indices = []
    for index, binary in enumerate((before, candidate)):
        destination = root / f"distinct-{index}"
        only = run(binary, consumer, *remote, "project-export-workspace", "--project", project_id,
                   "--expect-snapshot", snapshot, "--select", f"qoi/{name}",
                   "--select", f"different/{name}", "--into", destination)
        indices.append(only["transferred_object_bytes"])
        assert (destination / "qoi" / name).read_bytes() == release
        assert (destination / "different" / name).read_bytes() == other
    assert indices[0] == indices[1]
    print(json.dumps({
        "qoi_git": a.qoi_commit, "snapshot": snapshot,
        "input_package_sha256": sha256(release).hexdigest(), "input_package_bytes": len(release),
        "equal_source_proof": True, "each_store_and_project_offline": True,
        "receivers_have_independent_inodes": True, "paired": result, "distinct_only_bytes": indices,
    }, sort_keys=True))
