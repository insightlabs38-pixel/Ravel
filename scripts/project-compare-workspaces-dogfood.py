#!/usr/bin/env python3
"""Qualify pinned comparison on real source and independent writable workspaces."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
for item in ("ravel", "ravel_git", "scratch"):
    p.add_argument(item, type=lambda x: Path(x).resolve(strict=True))
a = p.parse_args()
git_pin = "b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"

def call(at, *args, expect=True, json_mode=True):
    cmd = [a.ravel, "--at", at, *map(str, args)]
    if json_mode:
        cmd.insert(1, "--json")
    ret = subprocess.run(cmd, capture_output=True, text=True)
    assert (ret.returncode == 0) == expect, (args, ret.stderr)
    return (json.loads(ret.stdout) if json_mode else ret.stdout) if expect else ret

def commit(at, message):
    return call(at, "commit", "-m", message, "--author-name", "Fixture",
                "--author-email", "fixture@example.invalid")["commit"]

with tempfile.TemporaryDirectory(prefix="ravel-compare-workspaces-", dir=a.scratch) as temp:
    root = Path(temp)
    history, app, config, project, view_a, view_b = (root/name for name in
        ("history", "app", "config", "project", "view-a", "view-b"))
    subprocess.run(["git","-c","protocol.file.allow=always","clone","--quiet","--bare","--no-local",
                    "--single-branch","--no-tags","-b","develop",a.ravel_git,history],check=True)
    subprocess.run(["git","-C",history,"update-ref","refs/heads/develop",git_pin],check=True)
    call(root,"git","import",history,"--into",app)
    source_commits = len(call(app,"log","--limit",400)["commits"])
    assert source_commits >= 200
    config.mkdir(); project.mkdir()
    (config/"feature").write_bytes(b"default\n")
    call(config,"init")
    call(config,"add","feature")
    commit(config,"independent config")
    call(project,"project","init","qualification")
    for name,path,mount in [("app",app,"product/app"),("config",config,"product/config")]:
        call(project,"project","component","add",name,"--repo",path,"--mount",mount)
    base = call(project,"project","snapshot","create")["snapshot"]["id"]
    early=call(project,"project","workspace","provision","Early","--from",base,"--into",view_a)["workspace"]
    modified = Path(early["components"]["app"])/"Cargo.toml"
    assert modified.is_file()
    with modified.open("ab") as stream:
        stream.write(b"\n# Dirty in one independent checkout; not in the Project Snapshot\n")
    dirty = modified.read_bytes()
    shutil.copy2(modified,app/"Cargo.toml")
    (app/"Cargo.toml").write_bytes(dirty.split(b"\n# Dirty ",1)[0]+b"\n# Exact native update\n")
    call(app,"add","Cargo.toml")
    changed_commit=commit(app,"exact source update")
    manifestid=call(project,"project","manifest")["manifest_id"]
    original=call(project,"project","manifest",json_mode=False)
    old_mount='mount = "product/config"'
    assert original.count(old_mount)==1,original
    layout=root/"layout.toml"
    layout.write_text(original.replace(old_mount,'mount = "settings"'))
    call(project,"project","apply",layout,"--expect",manifestid)
    after = call(project,"project","snapshot","create","--expect",base,"--pin",f"app=commit:{changed_commit}")["snapshot"]["id"]
    later=call(project,"project","workspace","provision","Later","--from",after,"--into",view_b)["workspace"]
    call(project,"project","workspace","open","Early")
    assert (Path(later["components"]["config"])/"feature").read_bytes()==b"default\n"
    assert Path(later["components"]["app"]) != Path(early["components"]["app"])
    command=("project","workspace","compare","Early","Later")
    report=call(project,*command,"--patch")["workspace_diff"]
    expected=call(project,"project","snapshot","diff",base,after,"--patch")["diff"]
    assert report["files"]==expected
    assert {row["path"] for row in expected["paths"]}=={"product/app/Cargo.toml","settings/feature"}
    assert len(report["pins"])==1 and report["pins"][0]["after"]["commit"]==changed_commit
    assert report["manifest_change"]["components"][0]["fields"]==["mount"]
    assert report["manifest_change"]["components"][0]["before_mount"]=="product/config"
    assert modified.read_bytes()==dirty and "Dirty in one independent" not in json.dumps(report)
    assert call(project,"project","workspace","status")["workspace"]["name"]=="Early"
    app.rename(root/"app-offline")
    config.rename(root/"config-offline")
    offline=call(project,*command,"--layout-only")["workspace_diff"]
    assert offline["files"] is None and offline["pins"]==report["pins"]
    assert offline["manifest_change"]==report["manifest_change"]
    assert not call(project,*command,expect=False).stdout
    assert modified.read_bytes()==dirty
    print(json.dumps({"git_pin": git_pin, "source_commits": source_commits, "from": base,
        "to": after, "distinct_writable_checkouts": True, "dirty_preserved": True,
        "mounted_diff_equals_exact_snapshot_diff": True, "offline_layout": offline}))
