#!/usr/bin/env python3
"""Restore an exact real Ravel executable as content, without its original Run."""
import hashlib
import ipaddress
import os
import json
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import uuid
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, build_opener

binary, sample = (Path(p).resolve(strict=True) for p in sys.argv[1:3])
options = set(sys.argv[3:])
assert options <= {"--project", "--rustfs"}
project = "--project" in options
rustfs = "--rustfs" in options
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
    index_size = next(e["bytes"] for e in artifact["entries"] if e["path"] == "index.html")
    remote_direct = None
    portable_seed = None
    if rustfs:
        address = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        endpoint = urlsplit(address)
        assert endpoint.scheme == "http" and ipaddress.ip_address(endpoint.hostname).is_loopback
        assert not endpoint.username and not endpoint.password and not endpoint.query
        remote = ("remote", "s3", "--endpoint", address, "--bucket",
                  os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", "content-pin-" + uuid.uuid4().hex)
        cli(root, *remote, "init")
        cli(root, *remote, "pin-backup-push", archive, "--expect", backup["backup"])
        manifest_bytes = (archive / "pins.json").stat().st_size
        archive.rename(root / "original-backup-offline")
        inspect = cli(root, *remote, "pin-backup-inspect", backup["backup"])["pin_backup_admission"]
        remotely = root / "provider-index"
        options = (*remote, "pin-backup-project", backup["backup"], "--pin", "historical-build",
                   "--select", "index.html", "--expect-artifact", artifact["id"],
                   "--artifact-budget", str(index_size))
        transfer_limit = min(inspect["encoded_transfer_bytes"] - 1, 24 << 20)
        remote_direct = cli(root, *options, "--into", remotely, "--transfer-byte-budget",
                            str(transfer_limit))["pin_backup_projection"]
        assert not remote_direct["whole_pack_verified"]
        assert remote_direct["projection"]["selected_logical_bytes"] == index_size
        assert remote_direct["part_bytes"] + manifest_bytes <= transfer_limit
        assert remote_direct["part_bytes"] < inspect["encoded_transfer_bytes"]
        remote_direct["full_archive_transfer_bytes"] = inspect["encoded_transfer_bytes"]
        remote_direct["charged_manifest_and_part_bytes"] = remote_direct["part_bytes"] + manifest_bytes
        refused = root / "insufficient-transfer"
        denied = raw(root, *options, "--into", refused, "--transfer-byte-budget",
                     str(remote_direct["charged_manifest_and_part_bytes"] - 1))
        assert denied.returncode and not refused.exists()
        seed = root / "portable-seed"
        seed_receipt = cli(root, *remote, "pin-backup-seed", backup["backup"], "--into", seed,
                           "--resume-byte-budget", str(8 << 20),
                           "--transfer-byte-budget", str(16 << 20))["pin_backup_seed"]
        assert seed_receipt["retained_parts"] == 1 and not seed_receipt["complete_seed"]
        assert seed_receipt["retained_bytes"] == 8 << 20
        before = {part.name: read_id(part) for part in seed.iterdir()}
        received = cli(root, *remote, "pin-backup-fetch", backup["backup"], "--into", archive,
                       "--resume-dir", seed, "--resume-read-only")
        assert received["artifact_pin_backup"]["backup"] == backup["backup"]
        assert received["resume"]["reused_parts"] == 1
        assert received["resume"]["reused_bytes"] == 8 << 20
        assert before == {part.name: read_id(part) for part in seed.iterdir()}
        portable_seed = {"prepared": seed_receipt, "read_only_restore": received["resume"],
                         "cache_bytes_unchanged": True}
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
    from_archive = root / "archived-index"
    from_runtime = root / "runtime-index"
    projected = cli(restored, "pipeline", "recover-artifact-pin", archive, "--pin",
                    "historical-build", "--expect-artifact", artifact["id"], "--expect-backup",
                    backup["backup"], "--into", from_archive, "--select", "index.html",
                    "--artifact-budget", str(index_size))["artifact_projection"]
    assert projected["original_id"] == artifact["id"]
    assert projected["artifact"]["id"] != artifact["id"]
    assert projected["selected_logical_bytes"] == index_size
    assert {x.name for x in from_archive.iterdir()} == {"index.html"}
    archive.rename(root / "archive-offline")
    direct = cli(restored, "pipeline", "export-artifact", artifact["id"], "--select",
                 "index.html", "--into", from_runtime, "--artifact-budget",
                 str(index_size), *scope)["artifact_projection"]
    assert projected == direct
    if remote_direct is not None:
        assert remote_direct["projection"] == direct
        assert (remotely / "index.html").read_bytes() == (from_archive / "index.html").read_bytes()
    assert (from_runtime / "index.html").read_bytes() == (from_archive / "index.html").read_bytes()
    recovered = root / "exact"
    cli(restored, "pipeline", "export-artifact", artifact["id"], "--into", recovered, *scope)
    for name in ("bin", "bin.copy"):
        assert read_id(sample) == read_id(recovered / name)
    ordinary = root / "portable-executable-content"
    separate = cli(restored, "pipeline", "artifact-file", artifact["id"], "bin", "--into",
                   ordinary, "--artifact-budget", str(sample.stat().st_size), *scope)["artifact_file"]
    assert separate["materialized_mode"] == "ordinary"
    assert separate["source"]["mode"] == 2
    assert ordinary.stat().st_mode & 0o177 == 0 and read_id(ordinary) == read_id(sample)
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
        projected_bytes=index_size, exact_archive_and_runtime_projection=True,
        portable_executable_bytes=separate["source"]["bytes"],
        original_executable_mode=separate["source"]["mode"],
        artifact=artifact["id"], backup=backup["backup"], bytes=total,
        payload_bytes=result["distinct_payload_bytes"], native_sha256=read_id(sample),
        matches_both_occurrences=True, sender_and_archive_offline=True,
        exact_budget_and_retry=True, independently_previewable=True,
        original_run_refused=True, project_receiver=project, rustfs_archive=rustfs,
        remote_direct_projection=remote_direct, portable_seed=portable_seed,
    ), sort_keys=True))
