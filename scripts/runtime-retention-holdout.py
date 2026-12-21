"""Build actual QOI outputs in both Runtime scopes and qualify explicit retention."""
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile


tool, source, scratch = [Path(arg).resolve(strict=True) for arg in sys.argv[1:4]]
revision = subprocess.check_output(
    ["git", "-C", source, "rev-parse", "HEAD"], text=True
).strip()
header = subprocess.check_output(["git", "-C", source, "show", f"{revision}:qoi.h"])
asset_hint = os.environ.get("RAVEL_PIN_ARCHIVE_ASSET")
asset = Path(asset_hint).resolve(strict=True) if asset_hint else None
if asset:
    with asset.open("rb") as stream:
        asset_digest = hashlib.file_digest(stream, "sha256").hexdigest()
    asset_bytes = asset.stat().st_size
else:
    asset_bytes = 0


def cli(at, *args, reject=False):
    p = subprocess.run([tool, "--json", "--at", at, *args], capture_output=True, text=True)
    if reject:
        assert p.returncode != 0, (args, p.stdout)
        return p.stderr
    if p.returncode != 0:
        raise RuntimeError((args, p.stdout, p.stderr))
    return json.loads(p.stdout)


def remote_roundtrip(root, scope, archive, receipt, artifact, image):
    from urllib.parse import urlsplit

    endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
    url = urlsplit(endpoint)
    assert url.scheme == "http" and url.hostname == "127.0.0.1" and url.port
    assert not url.username and not url.password and not url.path and not url.query and not url.fragment
    prefix = f"pin-backup-holdout/{root.name}"
    command = ("remote", "s3", "--endpoint", endpoint, "--bucket",
               os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", prefix)
    if scope == "repository":
        cli(root, *command, "init")
    logical = receipt["logical_payload_bytes"]
    expected = receipt["backup"]
    payload_size = (archive / "payload.pack").stat().st_size
    wire_size = (archive / "pins.json").stat().st_size + payload_size
    push = (*command, "pin-backup-push", archive, "--expect", expected)
    short = (*push, "--transfer-byte-budget", str(wire_size - 1))
    assert "encoded transfer byte budget" in cli(root, *short, reject=True)
    fresh = cli(root, *push, "--transfer-byte-budget", str(wire_size),
                "--artifact-budget", str(logical))["pin_backup_transfer"]
    assert fresh["archive"] == receipt
    assert fresh["distinct_parts"] >= (2 if asset else 1), fresh
    if scope == "repository":
        assert fresh["descriptor_new"] and fresh["uploaded_bytes"] > 0, fresh
    else:
        assert not fresh["descriptor_new"] and fresh["uploaded_bytes"] == 0, fresh
    admission = cli(root, *command, "pin-backup-inspect", expected,
                    "--artifact-budget", str(logical - 1),
                    "--transfer-byte-budget", str(wire_size - 1))["pin_backup_admission"]
    assert admission["manifest"]["backup"] == expected and not admission["manifest"]["verified"]
    assert not admission["artifact_fits"] and not admission["transfer_fits"]
    assert admission["encoded_transfer_bytes"] == wire_size
    sender = root / f"pin-backup-sender-offline-{scope}"
    archive.rename(sender)
    assert not archive.exists()
    target = root / f"received-s3-backup-{scope}"
    fetch = (*command, "pin-backup-fetch", expected, "--into", target)
    assert "budget" in cli(root, *fetch, "--artifact-budget", str(logical - 1), reject=True)
    assert not target.exists()
    assert "encoded transfer byte budget" in cli(
        root, *fetch, "--transfer-byte-budget", str(wire_size - 1), reject=True)
    assert not target.exists()
    seed = root / f"transport-seed-{scope}"
    seed_args = ("--resume-dir", seed, "--resume-byte-budget", str(payload_size)) if os.name == "posix" else ()
    done = cli(root, *fetch, "--artifact-budget", str(logical),
               "--transfer-byte-budget", str(wire_size), *seed_args)
    assert done["artifact_pin_backup"] == receipt
    cli(root, *fetch, reject=True)
    replay = None
    if seed_args:
        assert done["resume"]["fetched_bytes"] == payload_size
        before = {x.name: x.stat().st_mtime_ns for x in seed.iterdir()}
        replay_result = cli(root, *command, "pin-backup-fetch", expected,
                            "--into", root / f"verified-replay-{scope}", "--resume-read-only",
                            *seed_args)
        assert replay_result["artifact_pin_backup"] == receipt
        replay = replay_result["resume"]
        assert replay["fetched_bytes"] == 0 and replay["reused_bytes"] == payload_size
        assert before == {x.name: x.stat().st_mtime_ns for x in seed.iterdir()}
    for name in ("pins.json", "payload.pack"):
        with (sender / name).open("rb") as source, (target / name).open("rb") as received:
            assert hashlib.file_digest(source, "sha256").digest() == hashlib.file_digest(received, "sha256").digest()
    restore = root / f"remote-restore-{scope}"
    cli(root, "pipeline", "recover-artifact-pin", target, "--expect-backup", expected,
        "--pin", "release/alias", "--expect-artifact", artifact, "--into", restore)
    assert (restore / "sample.qoi").read_bytes() == image
    if asset:
        with (restore / "engine.bin").open("rb") as stream:
            assert hashlib.file_digest(stream, "sha256").hexdigest() == asset_digest
    assert not (restore / ".ravel").exists()
    return {"encoded_bytes": wire_size, "native_pack_bytes": payload_size,
            "distinct_parts": fresh["distinct_parts"], "uploaded_body_bytes": fresh["uploaded_bytes"],
            "new_descriptor": fresh["descriptor_new"], "recovered_byte_exact": True,
            "sender_archive_and_runtime_offline": True, "separate_exact_budgets": True,
            "descriptor_inspected_without_payload": True, "read_only_replay": replay}


with tempfile.TemporaryDirectory(prefix="ravel-retention-", dir=scratch) as tmp:
    root = Path(tmp)
    app, project = root / "app", root / "proj"
    app.mkdir()
    project.mkdir()
    cli(app, "init")
    (app / "qoi.h").write_bytes(header)
    (app / "sample.c").write_text(r"""#define QOI_IMPLEMENTATION
#include "qoi.h"
int main(void) {
    const unsigned char rgba[8] = {0, 40, 80, 255, 120, 160, 200, 255};
    return qoi_write("sample.qoi", rgba, &(qoi_desc){2, 1, 4, 0}) ? 0 : 1;
}
""")
    authored = """schema=1
name='retained-qoi'
[[tasks]]
name='encode'
argv=['/bin/sh','-c','src=.; test -f sample.c || src=app; cc "$src/sample.c" -o image-writer && ./image-writer']
outputs=['sample.qoi']
"""
    assets = []
    if asset:
        shutil.copyfile(asset, app / "ravel-image")
        assets.append("ravel-image")
        authored = authored.replace('./image-writer', './image-writer && cp "$src/ravel-image" engine.bin')
        authored = authored.replace("outputs=['sample.qoi']", "outputs=['engine.bin', 'sample.qoi']")
    (app / "pipeline.toml").write_text(authored)
    cli(app, "add", "qoi.h", "sample.c", "pipeline.toml", *assets)
    cli(app, "commit", "-m", "Pin real QOI input", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    cli(project, "project", "init", "retained-qoi")
    cli(project, "project", "component", "add", "app", "--repo", app, "--mount", "app")
    snap = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    outputs = []
    for scope, at, args, mode in (
        ("repository", app, (), ()),
        ("project", project, ("--component", "app", "--snapshot", snap), ("--project",)),
    ):
        run = cli(at, "pipeline", "run", "pipeline.toml", *args, "--trusted-host")["run"]
        assert run["state"] == "succeeded"
        artifacts = cli(at, "pipeline", "artifacts", run["id"], *mode)["artifacts"]
        assert len(artifacts) == 1
        artifact = artifacts[0]["artifact"]["id"]
        assert not cli(at, "pipeline", "artifact-pins", *mode)["artifact_pins"]["pins"]
        assert cli(at, "pipeline", "artifact-pin", "release/demo", artifact, *mode)["artifact_pin"]["created"]
        assert not cli(at, "pipeline", "artifact-pin", "release/demo", artifact, *mode)["artifact_pin"]["created"]
        before = cli(at, "pipeline", "artifact-census", *mode, "--deep")["artifact_census"]
        assert before["roles"]["retention_pin"]["manifests"] == 1
        assert before["roles"]["run"]["manifests"] == 1
        cli(at, "pipeline", "artifact-unpin", "release/demo",
            "--expect-artifact", "0" * 64, *mode, reject=True)
        assert len(cli(at, "pipeline", "artifact-pins", *mode)["artifact_pins"]["pins"]) == 1
        cli(at, "pipeline", "artifact-unpin", "release/demo", "--expect-artifact", artifact, *mode)
        after = cli(at, "pipeline", "artifact-census", *mode, "--deep")["artifact_census"]
        assert after["roles"]["retention_pin"]["manifests"] == 0
        assert after["roles"]["run"] == before["roles"]["run"]
        assert after["known_loose"] == before["known_loose"]
        out = root / f"export-{scope}"
        cli(at, "pipeline", "export-artifact", artifact, "--into", out, *mode)
        image = (out / "sample.qoi").read_bytes()
        assert image.startswith(b"qoif") and image[4:12] == bytes.fromhex("0000000200000001")
        outputs.append(image)
        evidence = {"scope": scope, "source_git_commit": revision, "run": run["id"],
                    "artifact": artifact, "bytes": len(image), "retained_role": before["roles"]["retention_pin"],
                    "wrong_expectation_refused": True, "no_physical_bytes_removed": True}
        if os.environ.get("RAVEL_TEST_PIN_ARCHIVE") == "1":
            names = ("--pin", "release/demo", "--pin", "release/alias")
            for label in ("release/demo", "release/alias"):
                cli(at, "pipeline", "artifact-pin", label, artifact, *mode)
            archive = root / f"pin-backup-{scope}"
            cmd = ("pipeline", "backup-artifact-pins", *names, "--into", archive, *mode)
            logical = len(image) + asset_bytes
            cli(at, *cmd, "--artifact-budget", str(logical - 1), reject=True)
            assert not archive.exists()
            receipt = cli(at, *cmd, "--artifact-budget", str(logical))["artifact_pin_backup"]
            assert (receipt["names"], receipt["manifests"], receipt["distinct_payloads"]) == (2, 1, 2 if asset else 1)
            assert receipt["logical_payload_bytes"] == logical
            runtime = at / (".ravel-project" if mode else ".ravel") / "runtime"
            runtime.rename(root / f"runtime-offline-{scope}")
            assert not runtime.exists()
            offline = root / f"recover-pins-{scope}"
            verified = cli(root, "pipeline", "verify-artifact-pin-backup", archive)["artifact_pin_backup"]
            assert verified == receipt
            cli(root, "pipeline", "recover-artifact-pin", archive, "--pin", "release/alias",
                "--expect-artifact", artifact, "--into", offline)
            assert (offline / "sample.qoi").read_bytes() == image
            assert not (offline / ".ravel").exists()
            evidence["standalone_backup_after_runtime_removed"] = receipt
            if asset:
                with (offline / "engine.bin").open("rb") as stream:
                    assert hashlib.file_digest(stream, "sha256").hexdigest() == asset_digest
                evidence["large_exact_output"] = {"bytes": asset_bytes, "sha256": asset_digest}
            if os.environ.get("RAVEL_TEST_PIN_ARCHIVE_S3") == "1":
                evidence["isolated_s3_backup"] = remote_roundtrip(
                    root, scope, archive, receipt, artifact, image)
        print(json.dumps(evidence, sort_keys=True))
    assert outputs[0] == outputs[1]
