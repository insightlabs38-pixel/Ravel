#!/usr/bin/env python3
"""Observe a real grouped receiver and independent owners of one shared pool."""
import argparse
import json
import subprocess
import tempfile
from pathlib import Path

p=argparse.ArgumentParser(description=__doc__)
for name in ("ravel","ravel_git","scratch"):
    p.add_argument(name,type=lambda x: Path(x).resolve(strict=True))
a=p.parse_args()
pin="71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"


def call(at,*args):
    p=subprocess.run([a.ravel,"--json","--at",at,*map(str,args)],capture_output=True)
    assert p.returncode==0,(args,p.stderr.decode())
    return json.loads(p.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-project-pools-",dir=a.scratch) as tmp:
    root=Path(tmp)
    donor,owner,remote,receiver,shared,side1,side2,project=(
      root/name for name in ("history.git","donor","remote","main","shared","first","second","project")
    )
    for directory in (side1,side2,project):
        directory.mkdir()
    subprocess.run(["git","-c","protocol.file.allow=always","clone","--quiet","--bare",
                    "--no-local","--single-branch","--no-tags","-b","develop",a.ravel_git,donor],check=True)
    subprocess.run(["git","-C",donor,"update-ref","refs/heads/develop",pin],check=True)
    call(root,"git","import",donor,"--branch","develop","--into",owner)
    call(root,"remote","init",remote)
    call(owner,"remote","push",remote)
    call(root,"remote","clone",remote,"--packed","--into",receiver)
    call(root,"pool","init",shared)
    for path in (side1,side2):
        call(path,"init","--pool",shared)
        (path/"file").write_bytes(b"shared content\n")
        call(path,"add","file")
        call(path,"commit","-m",path.name,"--author-name","Fixture","--author-email","fixture@example.invalid")
    call(project,"project","init","actual-pools")
    for name,path in [("main",receiver),("first",side1),("second",side2)]:
        call(project,"project","component","add",name,"--mount",name,"--repo",path)
    snapshot=call(project,"project","snapshot","create")["snapshot"]["id"]
    expected=call(receiver,"doctor","--storage")["storage"]
    assert expected["grouped_metadata"]["records"]>=512
    shared_observation=call(side1,"doctor","--storage")["storage"]
    found=call(project,"project","doctor","--storage",snapshot)["storage"]
    assert found["complete"] and len(found["pools"])==2
    plain=subprocess.check_output([a.ravel,"--at",project,"project","doctor","--storage",snapshot],
                                  text=True)
    assert f'{expected["blob_packs"]["committed_pack_file_bytes"]} committed Blob pack bytes' in plain
    assert f'{expected["grouped_metadata"]["records"]} grouped metadata records' in plain
    matches={tuple(c["name"] for c in row["components"]):row["storage"] for row in found["pools"]}
    assert matches=={("first","second"):shared_observation,("main",):expected}
    assert call(project,"project","doctor",snapshot,"--deep")["verification"]["repositories"]==3
    assert found==call(project,"project","doctor","--storage",snapshot)["storage"]
    side2.rename(root/"second-offline")
    report=call(project,"project","doctor","--storage",snapshot)["storage"]
    assert not report["complete"] and report["unavailable"][0]["component"]["name"]=="second"
    assert len(report["pools"])==2 and report["pools"][0]["storage"]==shared_observation
    print(json.dumps({"git_pin":pin,"complete":found,"after_one_offline":report},sort_keys=True))
