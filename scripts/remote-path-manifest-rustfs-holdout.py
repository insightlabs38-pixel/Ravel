#!/usr/bin/env python3
"""Recover the same wide path manifest through two native bank transports."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
a = p.parse_args()
binary, engine, codec = (x.resolve(strict=True) for x in (a.ravel, a.engine_git, a.codec_git))
endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
bound = urlsplit(endpoint)
assert bound.scheme == "http" and bound.hostname in ("localhost", "127.0.0.1")
bucket = os.environ["RAVEL_S3_TEST_BUCKET"]


def run(at, *args, rejected=False):
    result = subprocess.run(
        [binary, "--at", at, "--json", *args], capture_output=True, timeout=500
    )
    if rejected:
        assert result.returncode, args
        return
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-remote-manifest-") as directory:
    root = Path(directory)
    project, consumer = root / "project", root / "consumer"
    project.mkdir()
    consumer.mkdir()
    run(project, "project", "init", "wide-projection")
    selected = {}
    for name, git, initial in (("engine", engine, a.engine_commit), ("codec", codec, a.codec_commit)):
        owner = root / name
        run(root, "git", "import", git, "--from-commit", initial, "--preserve-signed",
            "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
        body = owner / "external-tables"
        body.mkdir()
        for number in range(1100):
            basename = f"row-{number:04d}.txt"
            data = f"{name} checked catalog row {number}\n".encode()
            (body / basename).write_bytes(data)
            selected[f"{name}/external-tables/{basename}"] = data
        (owner / "unselected.bin").write_bytes(b"irrelevant whole Blob" * (1 << 20))
        run(owner, "add", "--recursive", "external-tables")
        run(owner, "add", "unselected.bin")
        run(owner, "commit", "-m", "Prepare independent wide scoped tables",
            "--author-name", "Fixture", "--author-email", "fixture@example.test")
        run(project, "project", "component", "add", name, "--repo", owner, "--mount", name)
    project_id = run(project, "project", "show")["project"]["id"]
    snapshot = run(project, "project", "snapshot", "create")["snapshot"]["id"]
    local = root / "local-bank"
    begin = ("remote", "s3", "--endpoint", endpoint, "--region", "us-east-1",
             "--bucket", bucket, "--prefix", root.name)
    run(root, "remote", "init", local)
    run(project, "remote", "project-push", local, "--from", snapshot)
    run(project, *begin, "init")
    pushed = run(project, *begin, "project-push", "--from", snapshot, "--paged-bank")
    assert pushed["project_transfer"]["snapshot"] == snapshot
    for source in (project, root / "engine", root / "codec"):
        source.rename(source.with_name(source.name + "-offline"))
    manifest = root / "mounted-paths.txt"
    manifest.write_bytes("\r\n".join(reversed(list(selected))).encode())
    length = manifest.stat().st_size
    output = {}
    for protocol, remote in (("filesystem", ("remote", "project-export-workspace", local)),
                             ("rustfs", (*begin, "project-export-workspace"))):
        soft = root / f"{protocol}-refused"
        out = root / f"{protocol}-success"
        args = (*remote, "--project", project_id, "--expect-snapshot", snapshot, "--paths-from", manifest)
        run(consumer, *args, "--paths-byte-budget", str(length - 1), "--into", soft, rejected=True)
        assert not soft.exists()
        value = run(consumer, *args, "--paths-byte-budget", str(length), "--into", out)
        proof = value["workspace_export"]
        assert proof["scope"] == "verified_working_path_manifest_export"
        assert proof["snapshot"] == snapshot and proof["manifest_selection"]["paths"] == len(selected)
        assert "selected_paths" not in proof
        assert sorted(p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_file()) == sorted(selected)
        digest = sha256()
        for path, expected in sorted(selected.items()):
            actual = (out / path).read_bytes()
            assert actual == expected
            digest.update(path.encode() + b"\0" + actual)
        output[protocol] = {
            "selection": proof["manifest_selection"], "file_sha256": digest.hexdigest(),
            "downloaded_object_bytes": value.get("transferred_object_bytes"),
            "read_descriptor_bytes": value.get("transferred_descriptor_bytes"),
        }
        if protocol == "rustfs":
            assert value["transferred_object_bytes"] < (4 << 20)
    assert output["filesystem"]["selection"] == output["rustfs"]["selection"]
    assert output["filesystem"]["file_sha256"] == output["rustfs"]["file_sha256"]
    print(json.dumps({
        "snapshot": snapshot, "engine_git": a.engine_commit, "codec_git": a.codec_commit,
        "original_Project_and_owners_offline": True, "manifest_bytes": length,
        "read_files": len(selected), "paths_in_each_independent_owner": 1100,
        "one_byte_short_refused_without_output": True, "receivers": output,
    }, sort_keys=True))
