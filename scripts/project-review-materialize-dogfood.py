#!/usr/bin/env python3
"""Compare a materialized draft to exact real source and unchanged owners."""
import argparse
import hashlib
import io
import json
import os
import shutil
import stat
import subprocess
import tarfile
import tempfile
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
for name in ("ravel", "ravel_git", "opaque", "scratch"):
    parser.add_argument(name,type=lambda s: Path(s).resolve(strict=True))
a = parser.parse_args()
pin = "b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"
assert a.opaque.stat().st_size >= 9<<20
author = ("--author-name","Fixture","--author-email","fixture@example.invalid")


def call(at,*args,success=True):
    child=subprocess.run([a.ravel,"--json","--at",at,*map(str,args)],capture_output=True)
    assert (child.returncode==0)==success,(args,child.stderr.decode())
    return json.loads(child.stdout) if success else child


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream,"sha256").hexdigest()


with tempfile.TemporaryDirectory(dir=a.scratch,prefix="ravel-review-materialize-") as tmp:
    root=Path(tmp)
    owners= root/"owners"
    owners.mkdir()
    git,app,media,config,project=(owners/name for name in ("git","app","media","config","project"))
    subprocess.run(["git","-c","protocol.file.allow=always","clone","--quiet","--bare",
                    "--no-local","--single-branch","--no-tags","-b","develop",a.ravel_git,git],check=True)
    subprocess.run(["git","-C",git,"update-ref","refs/heads/develop",pin],check=True)
    raw=subprocess.check_output(["git","-C",git,"archive",pin])
    expected={}
    edited=None
    with tarfile.open(fileobj=io.BytesIO(raw)) as tree:
        for item in tree:
            if item.isdir():
                continue
            assert item.isfile(),item.name
            data=tree.extractfile(item).read()
            if item.name=="Cargo.toml":
                edited=data+b"\n# review edit\n"
                data=edited
            expected[f"source/app/{item.name}"]=(hashlib.sha256(data).hexdigest(), bool(item.mode & 0o111))
    assert edited is not None
    call(owners,"git","import",git,"--into",app)
    commits=call(app,"log","--limit","400")["commits"]
    assert len(commits)>=200
    media.mkdir(); config.mkdir(); project.mkdir()
    payload=media/"asset.bin"
    shutil.copyfile(a.opaque,payload)
    stable=config/"defaults.toml"
    stable.write_bytes(b"workspace=true\n")
    for at,file in [(media,payload),(config,stable)]:
        call(at,"init")
        call(at,"add",file.name)
        call(at,"commit",*author,"-m","exact base")
    call(project,"project","init","mounted-draft")
    for name,path,mount in [("app",app,"source/app"),("media",media,"assets"),("config",config,"settings")]:
        call(project,"project","component","add",name,"--repo",path,"--mount",mount)
    base=call(project,"project","snapshot","create")["snapshot"]["id"]
    (app/"Cargo.toml").write_bytes(edited)
    with payload.open("r+b") as f:
        f.seek(5<<20)
        byte=f.read(1)
        f.seek(-1,os.SEEK_CUR)
        f.write(bytes([byte[0]^0x80]))
    expected["assets/asset.bin"]=(digest(payload),False)
    expected["settings/defaults.toml"]=(digest(stable),False)
    for at,path in [(app,"Cargo.toml"),(media,payload.name)]:
        rev=call(at,"change","create","preview","--description","Proposed local change")["change"]["current"]["id"]
        call(at,"change","revise","preview","--expect",rev,"--path",path,*author,"-m","capture selected edit")
    draft=call(project,"project","change-set","create","mounted","--description","Two changes and retained config",
               "--base",base,"--select","app=preview","--select","media=preview")["change_set"]
    capsule=root/"review.rvreview"
    call(project,"project","change-set","export-review","mounted","--into",capsule)
    owners.rename(root/"offline")
    output=root/"view"
    scratch=root/"owned-scratch"
    scratch.mkdir()
    args=("project","change-set","materialize-review",capsule,"--into",output,"--scratch",scratch)
    rendered=call(root,*args)
    receipt=rendered["materialization"]
    assert rendered["scope"]=="offline_draft_materialization" and not rendered["published"]
    assert receipt["snapshot_base"]==base and receipt["selection"]==draft["selection"]
    actual={}
    for file in output.rglob("*"):
        assert not file.is_symlink()
        if file.is_file():
            actual[file.relative_to(output).as_posix()]=(digest(file),bool(file.stat().st_mode&stat.S_IXUSR))
    assert actual==expected,(actual.keys()-expected.keys(),expected.keys()-actual.keys())
    assert receipt["components"]==3 and receipt["files"]==len(actual)
    assert not list(scratch.iterdir()) and not owners.exists()
    refused=call(root,*args,success=False)
    assert not refused.stdout and not list(scratch.iterdir())
    assert digest(output/"assets/asset.bin")==expected["assets/asset.bin"][0]
    print(json.dumps({"git_pin":pin,"real_commits":len(commits),"receipt":receipt,
                      "same_bytes_and_executable_modes":True,"owners_offline":True,
                      "occupied_view_unchanged":True,"published":False},sort_keys=True))
