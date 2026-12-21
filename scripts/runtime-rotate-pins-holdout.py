#!/usr/bin/env python3
"""Atomically advance a release's two retained outputs and recover it offline."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit
import uuid

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("sample", type=Path)
parser.add_argument("--rustfs-channels", action="store_true")
parser.add_argument("--channel-cut-test-binary", type=Path)
options = parser.parse_args()
binary, sample = (p.resolve(strict=True) for p in (options.binary, options.sample))
test_channels = options.rustfs_channels
cut_binary = options.channel_cut_test_binary
assert not cut_binary or test_channels
if cut_binary:
    cut_binary = cut_binary.resolve(strict=True)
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
    old_archive = root / "older-generation"
    old_archive_id = None
    if test_channels:
        old_archive_id = invoke(
            sender, "pipeline", "backup-artifact-pins", "--pin", "release/app",
            "--pin", "release/codec", "--into", old_archive
        )["artifact_pin_backup"]["backup"]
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
    remote_receipt = None
    if test_channels:
        endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        uri = urlsplit(endpoint)
        assert (uri.scheme == "http" and ipaddress.ip_address(uri.hostname).is_loopback
                and not uri.username and not uri.password and not uri.query)
        prefix = "pin-channel-" + uuid.uuid4().hex
        remote = ("remote", "s3", "--endpoint", endpoint, "--bucket",
                  os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", prefix)
        name = "releases/latest"
        invoke(root, *remote, "init")
        first = invoke(root, *remote, "pin-backup-push", old_archive, "--expect", old_archive_id,
                       "--channel", name)
        assert first["channel_changed"] and first["pin_backup_channel"]["backup"] == old_archive_id
        second_archive = root / "alternate-new-generation"
        other_id = invoke(sender, "pipeline", "backup-artifact-pins", "--pin", "release/app", "--into",
                          second_archive)["artifact_pin_backup"]["backup"]
        new_id = observed["backup"]
        assert len({old_archive_id, new_id, other_id}) == 3

        def update(pair):
            artifact_id, location = pair
            return subprocess.run(
                [binary, "--at", root, "--json", *remote, "pin-backup-push", location,
                 "--expect", artifact_id, "--channel", name, "--expect-channel", old_archive_id],
                capture_output=True, timeout=180
            )

        with ThreadPoolExecutor(max_workers=2) as executor:
            results = list(executor.map(update, [(new_id, archive), (other_id, second_archive)]))
        good = [json.loads(x.stdout) for x in results if x.returncode == 0]
        assert len(good) == 1, [(p.returncode, p.stderr.decode()) for p in results]
        assert good[0]["channel_changed"]
        winner = good[0]["pin_backup_channel"]["backup"]
        assert winner in (new_id, other_id)
        channel = invoke(root, *remote, "pin-backup-channel", name)["pin_backup_channel"]
        assert channel["backup"] == winner and channel["payload_verified"] is False
        assert channel["generation"] == good[0]["pin_backup_channel"]["generation"]
        assert channel["generation"] != first["pin_backup_channel"]["generation"]
        invoke(root, *remote, "pin-backup-push", old_archive, "--expect", old_archive_id,
               "--channel", name, "--expect-channel", old_archive_id, refused=True)
        if winner != new_id:
            invoke(root, *remote, "pin-backup-push", archive, "--expect", new_id,
                   "--channel", name, "--expect-channel", winner)
        identical = invoke(root, *remote, "pin-backup-push", archive, "--expect", new_id,
                           "--channel", name, "--expect-channel", new_id)
        assert not identical["channel_changed"] and identical["pin_backup_transfer"]["uploaded_bytes"] == 0
        channel = invoke(root, *remote, "pin-backup-channel", name)["pin_backup_channel"]
        assert channel["backup"] == new_id
        assert channel["generation"] == identical["pin_backup_channel"]["generation"]
        historic = invoke(root, *remote, "pin-backup-inspect", old_archive_id)["pin_backup_admission"]
        assert historic["manifest"]["backup"] == old_archive_id
        cuts = []
        if cut_binary:
            cut_name = "releases/interruption"
            invoke(root, *remote, "pin-backup-push", old_archive, "--expect", old_archive_id,
                   "--channel", cut_name)
            for boundary, visible in (("before-pin-backup-channel", old_archive_id),
                                      ("after-pin-backup-channel", new_id)):
                control = dict(os.environ, RAVEL_TEST_BUNDLE_CUT=boundary,
                               RAVEL_ARTIFACT_CHANNEL_TEST_PREFIX=prefix,
                               RAVEL_ARTIFACT_CHANNEL_TEST_NAME=cut_name,
                               RAVEL_ARTIFACT_CHANNEL_TEST_OLD=old_archive_id,
                               RAVEL_ARTIFACT_CHANNEL_TEST_NEXT=new_id,
                               RAVEL_ARTIFACT_CHANNEL_TEST_BACKUP=str(archive))
                child = subprocess.run(
                    [cut_binary, "--exact", "s3_remote::pin_backup::tests::pin_backup_channel_cut_child",
                     "--ignored"], env=control, capture_output=True, timeout=180
                )
                assert child.returncode == 81, (child.returncode, child.stdout, child.stderr)
                pointer = invoke(root, *remote, "pin-backup-channel", cut_name)["pin_backup_channel"]
                assert pointer["backup"] == visible, pointer
                immutable = invoke(root, *remote, "pin-backup-inspect", new_id)["pin_backup_admission"]
                assert immutable["manifest"]["backup"] == new_id
                cuts.append({"boundary": boundary, "visible_backup": visible})
        old_archive.rename(root / "offline-previous-backup")
        second_archive.rename(root / "offline-alternate-backup")
        remote_receipt = {
            "namespace": name, "old": old_archive_id, "race_winner": winner, "new": new_id,
            "exactly_one_concurrent_transition": True, "stale_head_refused": True,
            "retry_uploaded_bytes": 0, "generation": channel["generation"],
            "historic_backup_still_available": True, "process_cuts": cuts,
        }
    sender.rename(root / "offline-sender")
    recovered = invoke(receiver, "pipeline", "import-artifact-pins", archive, "--project",
                       "--expect-backup", observed["backup"])["imported_artifact_pins"]
    assert recovered["created"] == 2
    assert names(receiver, "--project") == new
    assert not invoke(receiver, "pipeline", "list", "--project")["runs"]
    archive.rename(root / "offline-backup")
    if test_channels:
        remote_receiver = root / "remote-receiver"
        remote_receiver.mkdir()
        invoke(remote_receiver, "project", "init", "remote-packages")
        selected = invoke(root, *remote, "pin-backup-channel", name)["pin_backup_channel"]["backup"]
        assert selected == observed["backup"]
        remote_import = invoke(remote_receiver, *remote, "pin-backup-import-all", selected,
                         "--project")["pin_backup_import_all"]
        assert remote_import["imported"]["created"] == 2 and remote_import["whole_pack_verified"]
        assert names(remote_receiver, "--project") == new
        for remote_name, id in new.items():
            task = remote_name.split("/")[-1]
            into = root / f"offsite-{task}"
            invoke(remote_receiver, "pipeline", "export-artifact", id, "--project", "--into", into)
            assert digest(into / "build.tar.gz") == digest(sample)
            assert (into / "profile.txt").read_text() == f"{task} package generation 2\n"
        remote_receipt["distinct_payloads_recovered"] = remote_import["imported"]["distinct_payloads"]
        remote_receipt["restored_with_local_owners_and_archives_offline"] = True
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
        "archive_sample_bytes": sample.stat().st_size, "archive_sample_sha256": digest(sample),
        "offsite_channel": remote_receipt,
    }, sort_keys=True))
