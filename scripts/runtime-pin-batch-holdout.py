#!/usr/bin/env python3
"""Import a complete exact pin set into a fresh Project Runtime, offline."""
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
import uuid

ravel, sample = (Path(arg).resolve(strict=True) for arg in sys.argv[1:3])
assert sys.argv[3:] in ([], ["--rustfs"])
offsite = bool(sys.argv[3:])


def call(at, *argv):
    return subprocess.run([ravel, "--at", at, "--json", *argv],
                          capture_output=True, timeout=180)


def done(at, *argv):
    result = call(at, *argv)
    assert result.returncode == 0, result.stderr.decode()
    return json.loads(result.stdout)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


with tempfile.TemporaryDirectory(prefix="ravel-retention-batch-") as tmp:
    root = Path(tmp)
    sender = root / "sender"
    receiver = root / "receiver"
    for path in (sender, receiver):
        path.mkdir()
    done(sender, "init")
    done(receiver, "project", "init", "recovered")
    assert sample.stat().st_size > 32 << 20
    definition = "schema=1\nname='pin-batch-fixture'\n"
    for task in ("a", "b"):
        definition += (
            "[[tasks]]\nname='" + task + "'\n"
            "argv=['/bin/sh','-eu','-c',"
            "'cp \"$SAMPLE\" binary; printf " + task + " > " + task + ".txt']\n"
            "outputs=['binary','" + task + ".txt']\n[tasks.environment]\n"
            "SAMPLE=" + json.dumps(str(sample)) + "\n"
        )
    (sender / "pipeline.toml").write_text(definition)
    done(sender, "add", "pipeline.toml")
    done(sender, "commit", "-m", "Capture independent shared outputs", "--author-name",
         "Fixture", "--author-email", "fixture@example.test")
    run = done(sender, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"]
    rows = done(sender, "pipeline", "artifacts", run["id"])["artifacts"]
    by_task = {row["task"]: row["artifact"] for row in rows}
    assert set(by_task) == {"a", "b"}
    names = {"one": by_task["a"]["id"], "also-one": by_task["a"]["id"],
             "two": by_task["b"]["id"]}
    for name, artifact in names.items():
        done(sender, "pipeline", "artifact-pin", name, artifact)
    archive = root / "portable"
    pins = tuple(value for name in names for value in ("--pin", name))
    backup = done(sender, "pipeline", "backup-artifact-pins", *pins, "--into", archive)
    exact = backup["artifact_pin_backup"]
    assert exact["distinct_payloads"] == 3 and exact["manifests"] == 2 and exact["names"] == 3
    limit = sample.stat().st_size + 2
    assert exact["logical_payload_bytes"] == limit
    sender.rename(root / "sender-offline")
    offsite_receipt = None
    if offsite:
        endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        address = urlsplit(endpoint)
        assert address.scheme == "http" and ipaddress.ip_address(address.hostname).is_loopback
        assert not address.username and not address.password and not address.query
        remote = ("remote", "s3", "--endpoint", endpoint, "--bucket",
                  os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", "direct-pin-set-" + uuid.uuid4().hex)
        done(root, *remote, "init")
        done(root, *remote, "pin-backup-push", archive, "--expect", exact["backup"])
        manifest_bytes = (archive / "pins.json").stat().st_size
        pack_bytes = (archive / "payload.pack").stat().st_size
        archive.rename(root / "archive-offline")
        admission = done(root, *remote, "pin-backup-inspect", exact["backup"])["pin_backup_admission"]
        wire = admission["encoded_transfer_bytes"]
        assert wire == manifest_bytes + pack_bytes
        args = (*remote, "pin-backup-import-all", exact["backup"], "--prefix", "independent",
                "--project")
        for admitted_bytes, transfer in [(limit - 1, wire), (limit, wire - 1)]:
            denied = call(receiver, *args, "--artifact-budget", str(admitted_bytes),
                          "--transfer-byte-budget", str(transfer))
            assert denied.returncode and not (receiver / ".ravel-project/runtime").exists()
        offsite_receipt = done(receiver, *args, "--artifact-budget", str(limit),
                               "--transfer-byte-budget", str(wire))["pin_backup_import_all"]
        assert offsite_receipt["whole_pack_verified"]
        assert offsite_receipt["part_bytes"] == pack_bytes
        expected_parts = admission["part_requests_without_resume"]
        assert expected_parts >= 8 and offsite_receipt["part_requests"] == expected_parts
        assert not list((receiver / ".ravel-project/runtime").rglob("*.pack"))
        received = offsite_receipt["imported"]
        retry = done(receiver, *args)["pin_backup_import_all"]["imported"]
    else:
        args = ("pipeline", "import-artifact-pins", archive, "--expect-backup", exact["backup"],
                "--prefix", "independent", "--project", "--distinct-byte-budget")
        denied = call(receiver, *args, str(limit - 1))
        assert denied.returncode and not (receiver / ".ravel-project/runtime").exists()
        received = done(receiver, *args, str(limit))["imported_artifact_pins"]
        retry = done(receiver, *args, str(limit))["imported_artifact_pins"]
        archive.rename(root / "archive-offline")
    assert received["created"] == 3 and received["distinct_payload_bytes"] == limit
    assert retry["created"] == 0
    expected_names = {f"independent/{name}": value for name,value in names.items()}
    pins = done(receiver, "pipeline", "artifact-pins", "--project")["artifact_pins"]["pins"]
    assert {row["name"]: row["artifact"] for row in pins} == expected_names
    assert not done(receiver, "pipeline", "list", "--project")["runs"]
    for task, item in by_task.items():
        into = root / f"export-{task}"
        done(receiver, "pipeline", "export-artifact", item["id"], "--into", into, "--project")
        assert digest(into / "binary") == digest(sample)
        assert (into / f"{task}.txt").read_text() == task
    print(json.dumps({
        "observed_backup": exact["backup"],
        "all_names_recovered_after_sender_and_archive_offline": True,
        "runs_imported": 0,
        "different_artifacts": 2,
        "pin_names": 3,
        "distinct_payloads": 3,
        "distinct_bytes": limit,
        "shared_sample_sha256": digest(sample),
        "one_byte_short_refused_before_runtime_creation": True,
        "retry_created_no_new_pins": True,
        "direct_rustfs": offsite_receipt,
    }, sort_keys=True))
