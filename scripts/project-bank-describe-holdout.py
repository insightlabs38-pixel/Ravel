#!/usr/bin/env python3
"""Verify metadata-only discovery on a real Project bank with payloads offline."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

tool, source, scratch, opaque = [Path(x).resolve(strict=True) for x in sys.argv[1:5]]
revision = sys.argv[5]


def call(at, *args, error=None, machine=True):
    mode = ["--json"] if machine else []
    p = subprocess.run([tool, "--at", at, *mode, *args], capture_output=True)
    if error is not None:
        assert p.returncode and error in p.stderr and not p.stdout, (args, p.stdout, p.stderr)
        return
    assert p.returncode == 0, (args, p.stdout, p.stderr)
    return json.loads(p.stdout) if machine else p.stdout.decode()


with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-bank-inventory-") as d:
    root = Path(d)
    donor = root / "input.git"
    native = root / "app"
    assets = root / "assets"
    project = root / "project"
    remote = root / "remote"
    subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-local",
                    "--no-tags", "-b", "develop", source, donor], check=True)
    subprocess.run(["git", "-C", donor, "update-ref", "refs/heads/develop", revision], check=True)
    call(root, "git", "import", str(donor), "--branch", "develop", "--into", str(native))
    source_stats = call(native, "verify", "--deep")["verification"]["objects"]
    assert source_stats["commits"] >= 300
    for path in [assets, project]:
        path.mkdir()
    call(assets, "init")
    shutil.copyfile(opaque, assets / "original.tar.gz")
    call(assets, "add", "original.tar.gz")
    call(assets, "commit", "-m", "Source asset", "--author-name", "Fixture",
         "--author-email", "fixture@example.test")
    asset_tip = call(assets, "show", "@")
    app_tip = call(native, "show", "@")
    call(project, "project", "init", "bank-inventory")
    call(project, "project", "component", "add", "assets", "--repo", str(assets),
         "--mount", "assets")
    call(project, "project", "component", "add", "app", "--repo", str(native),
         "--mount", "apps/core", "--requires", "assets")
    snapshot = call(project, "project", "snapshot", "create")["snapshot"]
    call(root, "remote", "init", str(remote))
    call(project, "remote", "project-push", str(remote), "--branch", "published")
    headers = list((remote / "projects-v1/object-headers").iterdir())
    assert len(headers) == 1 and headers[0].is_file()
    header = headers[0]
    header_bytes = header.read_bytes()
    bank = remote / "projects-v1/object-bank"
    objects_offline = root / "offline-objects"
    bank.rename(objects_offline)
    for path in (native, assets, project):
        path.rename(root / ("offline-" + path.name))

    args = ("remote", "project-describe", str(remote), "--project", snapshot["project"],
            "--branch", "published")
    description = call(root, *args)
    inventory = description["inventory"]
    assert description["branch"] == "published"
    assert inventory["scope"] == "verified_snapshot_metadata"
    for key in ("project", "content", "manifest"):
        assert inventory[key] == snapshot[key]
    assert inventory["snapshot"] == snapshot["id"]
    rows = inventory["components"]
    assert [row["name"] for row in rows] == ["app", "assets"]
    assert rows[0]["mount"] == "apps/core" and rows[0]["requires"] == ["assets"]
    assert [row["commit"] for row in rows] == [app_tip["id"], asset_tip["id"]]
    assert [row["tree"] for row in rows] == [app_tip["root"], asset_tip["root"]]
    plain = call(root, *args, machine=False)
    assert "verified metadata only" in plain and "apps/core" in plain
    call(root, "remote", "project-describe", str(remote), "--project", snapshot["project"],
         "--branch", "missing", error=b"ref does not exist")
    changed = bytearray(header_bytes)
    changed[-1] ^= 1
    header.write_bytes(changed)
    call(root, *args, error=b"header")
    header.write_bytes(header_bytes)
    assert call(root, *args) == description
    assert not bank.exists()

    print(json.dumps({"git_source": revision, "native_commits": source_stats["commits"],
                      "exact_manifest": inventory["manifest"], "component_count": len(rows),
                      "head": inventory["snapshot"], "header_bytes": len(header_bytes),
                      "asset_bytes_not_loaded": opaque.stat().st_size,
                      "same_descriptor_after_restore": True,
                      "exact_inventory_sha256": hashlib.sha256(json.dumps(
                          inventory, sort_keys=True).encode()).hexdigest(),
                      "origins_and_object_bank_offline": True}, sort_keys=True))
