#!/usr/bin/env python3
"""Verify metadata-only discovery on a real Project bank with payloads offline."""
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import uuid
import subprocess
import sys
import tempfile

tool, source, scratch, opaque = [Path(x).resolve(strict=True) for x in sys.argv[1:5]]
revision = sys.argv[5]
mode = sys.argv[6] if len(sys.argv) == 7 else None
assert mode in {None, "--moving-ref", "--full-moving-ref", "--workspace", "--composed-paths"}
check_move = mode is not None
check_full = mode == "--full-moving-ref"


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
    if mode == "--composed-paths":
        (assets / "info.txt").write_bytes(b"exact retained asset descriptor\n")
        call(assets, "add", "info.txt")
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
    previous = snapshot["id"]
    if check_move:
        (native / "described-head.txt").write_text("exact new Project selection\n")
        call(native, "add", "described-head.txt")
        call(native, "commit", "-m", "Advance the published selection", "--author-name", "Fixture",
             "--author-email", "fixture@example.test")
        app_tip = call(native, "show", "@")
        snapshot = call(project, "project", "snapshot", "create", "--expect", previous,
                        "--pin", "app=@")["snapshot"]
        assert snapshot["id"] != previous
        call(project, "remote", "project-push", str(remote), "--branch", "published", "--expect", previous)
    catalog = (remote / "projects-v1/state.sqlite").as_uri() + "?mode=ro"
    with sqlite3.connect(catalog, uri=True) as db:
        identity, digest = db.execute(
            "SELECT snapshot, archive FROM project_refs WHERE project=? AND name=?",
            (uuid.UUID(snapshot["project"]).bytes, "published"),
        ).fetchone()
    db.close()
    assert identity.hex() == snapshot["id"]
    header = remote / "projects-v1/object-headers" / digest.hex()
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

    if check_move:
        objects_offline.rename(bank)
        hidden_header = root / "absent-current-header"
        header.rename(hidden_header)
        refuse = root / "requires-earlier"
        named = (str(remote), "--project", snapshot["project"], "--branch", "published",
                 "--component", "app")
        for command, extra in [
            ("project-clone-component", ()),
            ("project-export-paths", ("--select", "described-head.txt")),
        ]:
            call(root, "remote", command, *named, *extra, "--expect-snapshot", previous,
                 "--into", str(refuse), error=b"expected")
            assert not refuse.exists()
        if check_full:
            call(root, "remote", "project-clone", str(remote), "--project", snapshot["project"],
                 "--branch", "published", "--expect-snapshot", previous,
                 "--into", str(refuse), error=b"expected")
            assert not refuse.exists()
        if mode == "--composed-paths":
            call(root, "remote", "project-export-workspace", str(remote), "--project",
                 snapshot["project"], "--branch", "published", "--select", "apps/core/described-head.txt",
                 "--expect-snapshot", previous, "--into", str(refuse), error=b"expected")
            assert not refuse.exists()
        hidden_header.rename(header)
        exact = root / "exact-export"
        export = call(root, "remote", "project-export-paths", *named, "--select", "described-head.txt",
                      "--expect-snapshot", snapshot["id"], "--into", str(exact))["export"]
        assert export["snapshot"] == snapshot["id"]
        assert (exact / "described-head.txt").read_text() == "exact new Project selection\n"
        projection = root / "exact-clone"
        cloned = call(root, "remote", "project-clone-component", *named, "--expect-snapshot",
                      snapshot["id"], "--into", str(projection))["projection"]
        assert cloned["snapshot"] == snapshot["id"] and cloned["commit"] == app_tip["id"]
        assert call(projection, "verify", "--deep")["verification"]["objects"]["commits"] == source_stats["commits"] + 1

        if check_full:
            full = root / "exact-project-restore"
            restored = call(root, "remote", "project-clone", str(remote), "--project",
                            snapshot["project"], "--branch", "published", "--expect-snapshot",
                            snapshot["id"], "--into", str(full))["project_transfer"]
            assert restored["snapshot"] == snapshot["id"] and restored["project"] == snapshot["project"]
            checked = call(full, "project", "doctor", "--all-refs", "--deep")["verification"]
            assert checked["refs"] == {"main": snapshot["id"]}
            assert checked["repositories"] == 2

        if mode == "--workspace":
            core = root / "selected-workspace"
            cli = ("remote", "project-export-workspace", str(remote), "--project",
                   snapshot["project"], "--branch", "published", "--component", "app",
                   "--expect-snapshot", snapshot["id"])
            receipt = call(root, *cli, "--into", str(core))["workspace_export"]
            assert receipt["scope"] == "verified_working_export"
            assert receipt["snapshot"] == snapshot["id"] and receipt["source_content"] == snapshot["content"]
            assert [row["name"] for row in receipt["components"]] == ["app"]
            assert not (core / "assets").exists() and not (core / ".ravel").exists()
            assert (core / "apps/core/described-head.txt").read_bytes() == b"exact new Project selection\n"
            expected_file = subprocess.check_output(["git", "-C", donor, "show", f"{revision}:Cargo.toml"])
            assert (core / "apps/core/Cargo.toml").read_bytes() == expected_file
            assert not (core / "apps/core/.ravel").exists()
            full = root / "dependency-workspace"
            both = call(root, *cli, "--include-dependencies", "--into", str(full))["workspace_export"]
            assert sorted(row["name"] for row in both["components"]) == ["app", "assets"]
            assert (full / "assets/original.tar.gz").read_bytes() == opaque.read_bytes()
            assert (full / "apps/core/Cargo.toml").read_bytes() == expected_file
            repos = sorted(row["repository"] for row in both["components"])
            assert len(repos) == 2 and repos[0] != repos[1]
            assert not (full / ".ravel").exists()

        if mode == "--composed-paths":
            narrow = root / "selected-composed-paths"
            ready = ("remote", "project-export-workspace", str(remote), "--project",
                     snapshot["project"], "--branch", "published", "--expect-snapshot", snapshot["id"])
            picks = ("--select", "assets/info.txt", "--select", "apps/core/described-head.txt")
            exported = call(root, *ready, *picks, "--into", str(narrow))["workspace_export"]
            assert exported["scope"] == "verified_working_path_export"
            assert exported["snapshot"] == snapshot["id"] and exported["source_content"] == snapshot["content"]
            assert exported["selected_paths"] == ["apps/core/described-head.txt", "assets/info.txt"]
            assert len(exported["components"]) == 2
            assert (narrow / "assets/info.txt").read_bytes() == b"exact retained asset descriptor\n"
            assert (narrow / "apps/core/described-head.txt").read_bytes() == b"exact new Project selection\n"
            assert {str(path.relative_to(narrow)) for path in narrow.rglob("*") if path.is_file()} == set(exported["selected_paths"])
            for wrong in [("--include-dependencies",), ("--component", "app")]:
                call(root, *ready, *picks, *wrong, "--into", str(refuse), error=b"--select")
                assert not refuse.exists()
            call(root, *ready, "--into", str(refuse), error=b"--component")
            assert not refuse.exists()
            call(root, *ready, "--select", "assets/info.txt", "--select", "apps/core/not-present",
                 "--into", str(refuse), error=b"not found")
            assert not refuse.exists()

    print(json.dumps({"git_source": revision, "native_commits": source_stats["commits"],
                      "exact_manifest": inventory["manifest"], "component_count": len(rows),
                      "head": inventory["snapshot"], "header_bytes": len(header_bytes),
                      "asset_bytes_not_loaded": opaque.stat().st_size,
                      "same_descriptor_after_restore": True,
                      "moving_ref_guard_checked": check_move,
                      "full_restore_guard_checked": check_full,
                      "workspace_dependency_closure_checked": mode == "--workspace",
                      **({"working_paths": exported["selected_paths"],
                          "omitted_archive_bytes": opaque.stat().st_size,
                          "missing_path_publication_refused": True} if mode == "--composed-paths" else {}),
                      "exact_inventory_sha256": hashlib.sha256(json.dumps(
                          inventory, sort_keys=True).encode()).hexdigest(),
                      "origins_and_object_bank_offline": True}, sort_keys=True))
