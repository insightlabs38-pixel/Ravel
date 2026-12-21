#!/usr/bin/env python3
"""Preview an exact archived real binary with the Project and backup path offline."""
import http.client
import json
import os
from pathlib import Path
import shutil
import queue
import socket
import subprocess
import sys
import tempfile
import threading
import urllib.parse

ravel, asset = [Path(x).resolve(strict=True) for x in sys.argv[1:3]]
size = asset.stat().st_size
assert size > 32 << 20, "select a real binary larger than default preview admission"


def cli(at, *args, deny=False):
    proc = subprocess.run([ravel, "--json", "--at", at, *args], capture_output=True, timeout=60)
    if deny:
        assert proc.returncode and not proc.stdout, proc
        return json.loads(proc.stderr)
    assert not proc.returncode, proc.stderr.decode()
    return json.loads(proc.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-rollout-preview-") as scratch:
    root = Path(scratch)
    app, project, archive = (root / name for name in ("app", "project", "archive"))
    app.mkdir()
    project.mkdir()
    shutil.copyfile(asset, app / "input")
    landing = b"<!doctype html><title>Archive</title>\n"
    (app / "landing").write_bytes(landing)
    (app / "pipeline.toml").write_text(
        """schema=1
name='archived-binary'
[[tasks]]
name='assemble'
argv=['/bin/sh','-c','cp app/input image.bin && cp app/landing index.html']
outputs=['image.bin','index.html']
""", encoding="utf-8")
    (root / "release.toml").write_text(
        """schema=1
migration='none'
[[services]]
name='downloads'
task='assemble'
[[services]]
name='mirror'
task='assemble'
""", encoding="utf-8")
    cli(app, "init")
    cli(app, "add", "input", "landing", "pipeline.toml")
    cli(app, "commit", "-m", "Pin the real binary",
        "--author-name", "Fixture", "--author-email", "fixture@example.test")
    cli(project, "project", "init", "portable-downloads")
    cli(project, "project", "component", "add", "app", "--repo", app, "--mount", "app")
    snapshot = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    run = cli(project, "pipeline", "run", "pipeline.toml", "--component", "app",
              "--snapshot", snapshot, "--trusted-host")["run"]
    assert run["state"] == "succeeded"
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    distinct = size + len(landing)
    logical = 2 * distinct
    cli(project, "project", "rollout", "init", "local", "--port", str(port),
        "--spool-budget", str(logical))
    cli(project, "project", "rollout", "promote", "local", root / "release.toml",
        "--snapshot", snapshot, "--run", run["id"])
    generation = cli(project, "project", "rollout", "status", "local")["rollout"]["desired"]
    backup = cli(project, "project", "rollout", "backup-artifacts", "local",
                 "--generation", generation, "--into", archive)["rollout_artifact_backup"]
    assert backup["distinct_payloads"] == 2
    app.rename(root / "app-offline")
    project.rename(root / "project-offline")
    s3_transfer = None
    if os.environ.get("RAVEL_TEST_ROLLOUT_PREVIEW_S3") == "1":
        remote = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        url = urllib.parse.urlsplit(remote)
        assert (url.scheme == "http" and url.hostname == "127.0.0.1" and url.port
                and not url.path and not url.username and not url.query and not url.fragment)
        remote_args = ("remote", "s3", "--endpoint", remote, "--bucket",
                       os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", root.name)
        cli(root, *remote_args, "init")
        s3_transfer = cli(root, *remote_args, "pin-backup-push", archive,
                        "--expect", backup["backup"])["pin_backup_transfer"]
        assert s3_transfer["archive"] == backup
        archive.rename(root / "local-archive-offline")
        assert not archive.exists()
        archive = root / "downloaded"
        fetched = cli(root, *remote_args, "pin-backup-fetch", backup["backup"],
                      "--into", archive)["artifact_pin_backup"]
        assert fetched == backup
    args = ["project", "preview-rollout-backup", archive, "--expect", backup["backup"],
            "--service", "downloads", "--service", "mirror"]
    rejected = cli(root, *args, "--artifact-budget", str(logical - 1), deny=True)
    assert "budget" in rejected["message"]
    child = subprocess.Popen([ravel, "--json", *args, "--artifact-budget", str(logical),
                              "--requests", "2"], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        with asset.open("rb") as input:
            parts = []
            for name, offset in (("downloads", 16), ("mirror", size - 4096)):
                input.seek(offset)
                parts.append((name, offset, input.read(4096)))
        ready = queue.Queue(maxsize=1)
        threading.Thread(target=lambda: ready.put(child.stdout.readline()), daemon=True).start()
        line = ready.get(timeout=10)
        assert line, child.communicate(timeout=5)[1]
        result = json.loads(line)
        proof = result["rollout_backup_preview"]
        assert proof["logical_bytes"] == logical and proof["distinct_spool_bytes"] == distinct
        assert not proof["source_verified"]
        archive.rename(root / "archive-offline")
        endpoint = urllib.parse.urlsplit(result["url"])
        assert endpoint.hostname == "127.0.0.1"
        for name, start, expected in parts:
            end = start + len(expected) - 1
            transport = http.client.HTTPConnection(endpoint.hostname, endpoint.port, timeout=3)
            try:
                transport.request("GET", f"/{name}/image.bin", headers={"Range": f"bytes={start}-{end}"})
                response = transport.getresponse()
                assert response.status == 206 and response.read() == expected
                assert response.getheader("Content-Range") == f"bytes {start}-{end}/{size}"
            finally:
                transport.close()
        assert child.wait(timeout=5) == 0
        print(json.dumps({"archive_path_taken_offline_after_spooling": True, "preview": proof,
                          "body": asset.name, "served_exact_range_bytes": 8192,
                          "undersized_logical_admission_refused": True,
                          "s3_transfer": s3_transfer}, sort_keys=True))
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
