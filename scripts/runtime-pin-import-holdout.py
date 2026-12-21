#!/usr/bin/env python3
"""Restore an exact real Ravel executable as content, without its original Run."""
import hashlib
import json
from pathlib import Path
import select
import subprocess
import sys
import tempfile
from urllib.request import ProxyHandler, build_opener

binary, sample = (Path(p).resolve(strict=True) for p in sys.argv[1:3])
assert sys.argv[3:] in ([], ["--project"])
project = bool(sys.argv[3:])
scope = ("--project",) if project else ()
runtime = ".ravel-project/runtime" if project else ".ravel/runtime"


def read_id(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def raw(at, *args):
    return subprocess.run(
        [binary, "--at", at, "--json", *args], capture_output=True, timeout=180
    )


def cli(at, *args):
    result = raw(at, *args)
    assert result.returncode == 0, result.stderr.decode()
    return json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-pin-import-") as tmp:
    root = Path(tmp)
    sender = root / "source"
    restored = root / "restored"
    for path in (sender, restored):
        path.mkdir()
    cli(sender, "init")
    cli(restored, *(("project", "init", "recovered") if project else ("init",)))
    assert sample.stat().st_size > 32 << 20
    (sender / "pipeline.toml").write_text(
        "schema=1\nname='build-outputs'\n[[tasks]]\nname='package'\n"
        "argv=['/bin/sh','-eu','-c',"
        "'cp \"$PINNED_SAMPLE\" bin; cp bin bin.copy; \"$PINNED_SAMPLE\" --version > index.html']\n"
        "outputs=['bin','bin.copy','index.html']\n[tasks.environment]\n"
        f"PINNED_SAMPLE={json.dumps(str(sample))}\n",
        encoding="utf-8",
    )
    cli(sender, "add", "pipeline.toml")
    cli(sender, "commit", "-m", "Retain exact previously built sample", "--author-name",
        "Fixture", "--author-email", "fixture@example.test")
    run = cli(sender, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"]
    artifact = cli(sender, "pipeline", "artifacts", run["id"])["artifacts"][0]["artifact"]
    cli(sender, "pipeline", "artifact-pin", "historical-build", artifact["id"])
    archive = root / "artifact-pins"
    backup = cli(sender, "pipeline", "backup-artifact-pins", "--pin", "historical-build",
                 "--into", archive)["artifact_pin_backup"]
    sender.rename(root / "source-offline")
    total = sum(e["bytes"] for e in artifact["entries"])
    args = ("pipeline", "import-artifact-pin", archive, "--pin", "historical-build",
            "--expect-artifact", artifact["id"], "--expect-backup", backup["backup"],
            "--as", "recovered-build", *scope)
    assert raw(restored, *args, "--artifact-budget", str(total - 1)).returncode
    assert not (restored / runtime).exists()
    result = cli(restored, *args, "--artifact-budget", str(total))["imported_artifact_pin"]
    assert result["created"] and result["distinct_payloads"] == 2
    retry = cli(restored, *args)["imported_artifact_pin"]
    assert not retry["created"] and retry["artifact"] == result["artifact"]
    assert result["distinct_payload_bytes"] == total - sample.stat().st_size
    archive.rename(root / "archive-offline")
    recovered = root / "exact"
    cli(restored, "pipeline", "export-artifact", artifact["id"], "--into", recovered, *scope)
    for name in ("bin", "bin.copy"):
        assert read_id(sample) == read_id(recovered / name)
    denied = raw(restored, "pipeline", "preview", artifact["id"], "--run", run["id"],
                 "--task", "package", "--requests", "1", "--spool-budget", str(total), *scope)
    assert denied.returncode and not denied.stdout and b"Run" in denied.stderr, denied
    with subprocess.Popen(
        [binary, "--at", restored, "--json", "pipeline", "preview", artifact["id"],
         "--requests", "1", "--spool-budget", str(total), *scope],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as server:
        try:
            assert select.select([server.stdout], [], [], 20)[0], "preview not ready"
            line = server.stdout.readline()
            assert line, server.communicate(timeout=3)
            readiness = json.loads(line)
            assert readiness["artifact"] == artifact["id"] and "output" not in readiness
            opener = build_opener(ProxyHandler({}))
            with opener.open(readiness["url"], timeout=3) as response:
                assert response.read() == (recovered / "index.html").read_bytes()
            assert server.wait(timeout=15) == 0
        finally:
            if server.poll() is None:
                server.kill()
    print(json.dumps(dict(
        artifact=artifact["id"], backup=backup["backup"], bytes=total,
        payload_bytes=result["distinct_payload_bytes"], native_sha256=read_id(sample),
        matches_both_occurrences=True, sender_and_archive_offline=True,
        exact_budget_and_retry=True, independently_previewable=True,
        original_run_refused=True, project_receiver=project,
    ), sort_keys=True))
