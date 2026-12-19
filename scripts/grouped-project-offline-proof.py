#!/usr/bin/env python3
"""Use a grouped fresh clone as a real Project component and restore offline."""
from hashlib import file_digest, sha256
import json
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

tool, source, scratch = [Path(x).resolve(strict=True) for x in sys.argv[1:]]
pin = "71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"


def run(at, *args):
    p = subprocess.run([tool, "--json", "--at", at, *args], capture_output=True)
    assert p.returncode == 0, (args, p.stderr)
    return json.loads(p.stdout)


def digest(path):
    with path.open("rb") as f:
        return file_digest(f, "sha256").hexdigest()


def tree(root, exclude_repo=False):
    exact = []
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if exclude_repo and ".ravel" in relative.parts:
            continue
        if path.is_symlink():
            exact.append((relative.as_posix(), "link", path.readlink().as_posix()))
        elif path.is_file():
            exact.append((relative.as_posix(), bool(path.stat().st_mode & stat.S_IXUSR), digest(path)))
    return exact


def commit(at, name, content):
    (at / name).write_bytes(content)
    run(at, "add", name)
    return run(at, "commit", "-m", "offline Project fixture", "--author-name",
               "Fixture", "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(dir=scratch, prefix="grouped-project-proof-") as td:
    top = Path(td)
    project, app, assets = (top / k for k in ("project", "app", "assets"))
    donor, native, bank = (top / k for k in ("donor.git", "imported", "bank"))
    subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-local",
                    "--no-tags", "-b", "develop", source, donor], check=True)
    subprocess.run(["git", "-C", donor, "update-ref", "refs/heads/develop", pin], check=True)
    run(top, "git", "import", donor, "--branch", "develop", "--into", native)
    tip = run(native, "show", "@")["id"]
    run(top, "remote", "init", bank)
    run(native, "remote", "push", bank)
    receipt = run(top, "remote", "clone", bank, "--expect-head", tip, "--packed", "--into", app)
    assert receipt["minimum_repository_schema"] == 18
    assert receipt["transfer"]["commit"] == tip and receipt["metadata_pack"]["records"] == 2400
    for owned in (donor, native, bank):
        shutil.rmtree(owned)

    assets.mkdir()
    run(assets, "init")
    asset_tip = commit(assets, "asset.txt", b"independent Project component\n")
    project.mkdir()
    run(project, "project", "init", "grouped-offline")
    for name, repository in (("app", app), ("assets", assets)):
        run(project, "project", "component", "add", name, "--repo", repository, "--mount", name)
    base = run(project, "project", "snapshot", "create")["snapshot"]["id"]
    archive = top / "base.ravel"
    run(project, "project", "bundle-refs", "--into", archive)
    updated = commit(app, "fixture-offline-edit.txt", b"grouped parent plus loose update\n")
    final = run(project, "project", "snapshot", "create", "--pin", "app=@")["snapshot"]["id"]
    assert final != base and updated != tip
    expected = {"app": tree(app, exclude_repo=True), "assets": tree(assets, exclude_repo=True)}
    delta = top / "step.ravel"
    run(project, "project", "bundle-delta-live", archive, "--into", delta)
    for old in (project, app, assets):
        old.rename(top / ("offline-" + old.name))
    restored, files = top / "restored", top / "files"
    run(top, "project", "restore-refs", delta, "--base", archive, "--into", restored)
    run(restored, "project", "doctor", "--all-refs", "--deep")
    assert run(restored, "project", "snapshot", "show", "main")["snapshot"]["id"] == final
    run(restored, "project", "workspace", "create", "exact", "--from", "main")
    run(restored, "project", "workspace", "materialize", "exact", "--into", files)
    assert all(tree(files / name) == checked for name, checked in expected.items())
    print(json.dumps({
        "native_git_pin": pin, "binary_sha256": digest(tool), "base_snapshot": base,
        "restored_snapshot": final, "first_app_commit": tip, "second_app_commit": updated,
        "asset_commit": asset_tip, "base_archive_bytes": archive.stat().st_size,
        "increment_bytes": delta.stat().st_size, "metadata_group": receipt["metadata_pack"],
        "restored_file_counts": {name: len(rows) for name, rows in expected.items()},
        "restored_tree_digests": {name: sha256(json.dumps(rows).encode()).hexdigest()
                                  for name, rows in expected.items()},
        "original_component_roots_offline": True,
    }, sort_keys=True))
