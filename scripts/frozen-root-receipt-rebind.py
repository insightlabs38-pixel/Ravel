#!/usr/bin/env python3
"""Rehearse a frozen-root receipt across a disposable offline shared-pool move."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

parser=argparse.ArgumentParser(description=__doc__)
for item in ("ravel","ravel_git","scratch"):
    parser.add_argument(item,type=lambda x:Path(x).resolve(strict=True))
a=parser.parse_args()
pin="b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"

def call(at,*argv,expected=True):
    run=subprocess.run([a.ravel,"--json","--at",at,*map(str,argv)],capture_output=True)
    assert (run.returncode==0)==expected,(argv,run.stderr.decode())
    if expected:return json.loads(run.stdout)
    assert not run.stdout

paths=subprocess.check_output(["git","-C",a.ravel_git,"ls-tree","-r","--name-only",pin,"src","tests"]).decode().splitlines()[:32]
files=[subprocess.check_output(["git","-C",a.ravel_git,"show",f"{pin}:{p}"]) for p in paths]
assert len(files)==32
with tempfile.TemporaryDirectory(prefix="ravel-root-receipt-move-",dir=a.scratch) as scope:
    root=Path(scope)
    old,new,project=(root/x for x in ("old pool","same moved pool","Project"))
    project.mkdir()
    created=call(root,"pool","init",old)
    pool=created["pool"]
    if isinstance(pool,dict):pool=pool["id"]
    members=[]
    call(project,"project","init","retention-rebind")
    for name in ("app","lib"):
        repo=root/name
        repo.mkdir()
        members.append(repo)
        call(repo,"init","--pool",old)
        for i,blob in enumerate(files):
            (repo/f"f-{i:02}").write_bytes(blob)
        (repo/"independent").write_bytes(hashlib.shake_256(name.encode()).digest(256<<10))
        call(repo,"add","--recursive",".")
        call(repo,"commit","-m","capture published files","--author-name","Fixture","--author-email","fixture@example.invalid")
        call(project,"project","component","add",name,"--repo",repo,"--mount",name)
    snapshot=call(project,"project","snapshot","create")["snapshot"]["id"]
    subject=members[0]/"staged"
    subject.write_bytes(b"exact staged work across same-pool move")
    call(members[0],"add","staged")
    before=call(root,"pool","audit",old,"--deep","--freeze-roots")["audit"]
    fingerprint=before["frozen_root_capture"]["root_set"]
    old.rename(new)
    call(root,"pool","audit",new,"--deep","--freeze-roots","--expect-root-set",fingerprint,expected=False)
    call(members[0],"pool","rebind",new,"--expect",pool)
    call(root,"pool","audit",new,"--deep","--freeze-roots","--expect-root-set",fingerprint,expected=False)
    call(members[1],"pool","rebind",new,"--expect",pool)
    after=call(root,"pool","audit",new,"--deep","--freeze-roots","--expect-root-set",fingerprint)["audit"]
    assert after["observed"]==before["observed"]==2
    assert after["retained_objects_observed"]==before["retained_objects_observed"]
    assert after["frozen_root_capture"]["root_set"]==fingerprint
    assert subject.read_bytes()==b"exact staged work across same-pool move"
    status=call(members[0],"status","--tracked-only")
    assert any(row["path"]=="staged" and row["staged"]=="added" for row in status["paths"])
    verified=call(project,"project","doctor",snapshot,"--deep")["verification"]
    assert verified["snapshot"]==snapshot and verified["repositories"]==2
    print(json.dumps({"git_pin":pin,"published_snapshot":snapshot,"physical_move_is_fixture_only":True,
        "frozen_refused_with_zero_or_one_rebound_member":True,"observed_members_after":2,
        "retained_objects":after["retained_objects_observed"],"root_set_before_and_after":fingerprint,
        "exact_staged_file_and_project_snapshot_preserved":True},sort_keys=True))
