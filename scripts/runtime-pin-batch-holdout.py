#!/usr/bin/env python3
"""Import a complete exact pin set into a fresh Project Runtime, offline."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ravel, sample = (Path(arg).resolve(strict=True) for arg in sys.argv[1:3])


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
    args = ("pipeline", "import-artifact-pins", archive, "--expect-backup", exact["backup"],
            "--prefix", "independent", "--project", "--distinct-byte-budget")
    denied = call(receiver, *args, str(limit - 1))
    assert denied.returncode and not (receiver / ".ravel-project/runtime").exists()
    received = done(receiver, *args, str(limit))["imported_artifact_pins"]
    assert received["created"] == 3 and received["distinct_payload_bytes"] == limit
    assert done(receiver, *args, str(limit))["imported_artifact_pins"]["created"] == 0
    archive.rename(root / "archive-offline")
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
    }, sort_keys=True))
