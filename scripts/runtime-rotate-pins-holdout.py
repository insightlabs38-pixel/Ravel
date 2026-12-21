#!/usr/bin/env python3
"""Atomically advance a release's two retained outputs and recover it offline."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

binary, sample = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
assert sample.stat().st_size > 8 << 20


def invoke(at, *args, refused=False):
    result = subprocess.run(
        [binary, "--at", at, "--json", *args], capture_output=True, timeout=240
    )
    if refused:
        assert result.returncode, args
        return None
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


with tempfile.TemporaryDirectory(prefix="ravel-rotate-artifacts-") as tmp:
    root = Path(tmp)
    sender, receiver = (root / name for name in ("sender", "receiver"))
    sender.mkdir()
    receiver.mkdir()
    invoke(sender, "init")
    (sender / "package-input").mkdir()
    invoke(receiver, "project", "init", "offline-packages")
    pipeline = "schema = 1\nname = 'package-release'\nisolated_jobs = 2\n"
    for task in ("app", "codec"):
        pipeline += f"""
[[tasks]]
name = '{task}'
argv = ['/bin/sh','-ec','cp "$ARCHIVE" build.tar.gz; cat package-input/{task}.txt > profile.txt']
inputs = ['package-input/{task}.txt']
inputs_only = true
outputs = ['build.tar.gz','profile.txt']
[tasks.environment]
ARCHIVE = {json.dumps(str(sample))}
"""
    (sender / "pipeline.toml").write_text(pipeline, encoding="utf-8")

    def build(generation):
        for task in ("app", "codec"):
            (sender / "package-input" / f"{task}.txt").write_text(
                f"{task} package generation {generation}\n", encoding="utf-8"
            )
        invoke(sender, "add", "pipeline.toml", "package-input/app.txt", "package-input/codec.txt")
        commit = invoke(
            sender, "commit", "-m", "Record package generation " + str(generation),
            "--author-name", "Fixture", "--author-email", "fixture@example.test"
        )["commit"]
        run = invoke(sender, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
        assert run["state"] == "succeeded", run
        rows = invoke(sender, "pipeline", "artifacts", run["id"])["artifacts"]
        artifacts = {f"release/{row['task']}": row["artifact"]["id"] for row in rows}
        logical = sum(file["bytes"] for row in rows for file in row["artifact"]["entries"])
        return commit, run["id"], artifacts, logical

    def names(at, *flags):
        entries = invoke(at, "pipeline", "artifact-pins", *flags)["artifact_pins"]["pins"]
        return {entry["name"]: entry["artifact"] for entry in entries}

    def emit_plan(target, previous, chosen):
        definition = "schema = 1\n"
        for name, id in chosen.items():
            definition += f"\n[[pins]]\nname = '{name}'\nartifact = '{id}'\n"
            if name in previous:
                definition += f"expected = '{previous[name]}'\n"
        target.write_text(definition, encoding="utf-8")

    a_commit, a_run, old, _ = build(1)
    b_commit, b_run, new, logical = build(2)
    assert old.keys() == new.keys() and not set(old.values()) & set(new.values())
    initial, update, stale = (root / f"{name}.toml" for name in ("initial", "update", "stale"))
    emit_plan(initial, {}, old)
    emit_plan(update, old, new)
    emit_plan(stale, {**old, "release/codec": new["release/codec"]}, new)
    invoke(sender, "pipeline", "artifact-pin-set", initial)
    invoke(sender, "pipeline", "artifact-pin-set", stale, refused=True)
    assert names(sender) == old
    invoke(sender, "pipeline", "artifact-pin-set", update, "--artifact-budget", str(logical - 1),
           refused=True)
    assert names(sender) == old
    receipt = invoke(sender, "pipeline", "artifact-pin-set", update, "--artifact-budget",
                     str(logical))["artifact_pin_set"]
    assert names(sender) == new and receipt["verified_distinct_payloads"] == 3
    assert receipt["verified_logical_bytes"] == logical and receipt["verified_artifacts"] == 2
    assert invoke(sender, "show", "@")["id"] == b_commit
    for name, artifact in old.items():
        into = root / f"historical-{name.split('/')[-1]}"
        invoke(sender, "pipeline", "export-artifact", artifact, "--into", into)
        assert digest(into / "build.tar.gz") == digest(sample)
        assert (into / "profile.txt").read_text() == f"{name.split('/')[-1]} package generation 1\n"

    archive = root / "archived-pins"
    observed = invoke(sender, "pipeline", "backup-artifact-pins", "--pin", "release/app",
                      "--pin", "release/codec", "--into", archive)["artifact_pin_backup"]
    assert observed["distinct_payloads"] == 3
    sender.rename(root / "offline-sender")
    recovered = invoke(receiver, "pipeline", "import-artifact-pins", archive, "--project",
                       "--expect-backup", observed["backup"])["imported_artifact_pins"]
    assert recovered["created"] == 2
    assert names(receiver, "--project") == new
    assert not invoke(receiver, "pipeline", "list", "--project")["runs"]
    archive.rename(root / "offline-backup")
    for name, id in new.items():
        task = name.split("/")[-1]
        into = root / f"restored-{task}"
        invoke(receiver, "pipeline", "export-artifact", id, "--project", "--into", into)
        assert digest(into / "build.tar.gz") == digest(sample)
        assert (into / "profile.txt").read_text() == f"{task} package generation 2\n"
    print(json.dumps({
        "original_commit": a_commit, "next_commit": b_commit, "original_run": a_run,
        "next_run": b_run, "old_pins": old, "new_pins": new, "archive": observed["backup"],
        "inputs_retained_after_rotation": True, "sender_and_backup_offline": True,
        "distinct_payloads_verified": receipt["verified_distinct_payloads"],
        "logical_bytes_admitted": logical, "distinct_backup_bytes": observed["logical_payload_bytes"],
        "archive_sample_bytes": sample.stat().st_size, "archive_sample_sha256": digest(sample)
    }, sort_keys=True))
