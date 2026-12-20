#!/usr/bin/env python3
"""Compare independently advanced filesystem refs without transferring a Commit."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

q=argparse.ArgumentParser(description=__doc__)
for item in ("ravel","ravel_git","scratch"):
    q.add_argument(item,type=lambda x:Path(x).resolve(strict=True))
a=q.parse_args()
git_pin="b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"

def cli(at,*argv,expected=True):
    r=subprocess.run([a.ravel,"--json","--at",at,*map(str,argv)],capture_output=True)
    assert (r.returncode==0)==expected,(argv,r.stderr.decode())
    if expected:return json.loads(r.stdout)
    assert not r.stdout

def commit(repo,title):
    return cli(repo,"commit","-m",title,"--author-name","Fixture","--author-email","fixture@example.invalid")["commit"]

with tempfile.TemporaryDirectory(prefix="ravel-remote-compare-",dir=a.scratch) as tmp:
    root=Path(tmp)
    bare,source,remote,peer=(root/n for n in ("ravel.git","source","remote","peer"))
    subprocess.run(["git","-c","protocol.file.allow=always","clone","--quiet","--bare",
                    "--no-local","--single-branch","--no-tags","-b","develop",a.ravel_git,bare],check=True)
    subprocess.run(["git","-C",bare,"update-ref","refs/heads/develop",git_pin],check=True)
    cli(root,"git","import",bare,"--into",source)
    history=cli(source,"log","--limit",400)["commits"]
    assert len(history)>=200
    base=history[0]["id"]
    cli(root,"remote","init",remote)
    cli(source,"remote","push",remote,"--from","commit:"+base)
    cli(root,"remote","clone",remote,"--expect-head",base,"--into",peer)
    assert cli(peer,"remote","compare",remote)["comparison"]["relation"]=="equal"
    (source/"upstream-file").write_bytes(b"independent upstream update\n")
    cli(source,"add","upstream-file")
    upstream=commit(source,"upstream")
    cli(source,"remote","push",remote,"--expect",base)
    behind=cli(peer,"remote","compare",remote)["comparison"]
    assert (behind["relation"],behind["local_only"],behind["remote_only"])==("behind",0,1)
    (peer/"local-file").write_bytes(b"independent local update\n")
    cli(peer,"add","local-file")
    local=commit(peer,"peer")
    unfinished=b"keep the unstaged local edit"
    (peer/"local-file").write_bytes(unfinished)
    refs=cli(root,"remote","list",remote)
    result=cli(peer,"remote","compare",remote)["comparison"]
    assert (result["relation"],result["local_only"],result["remote_only"])==("diverged",1,1)
    assert result["merge_bases"]==[base] and result["local"]==local and result["remote"]==upstream
    assert cli(root,"remote","list",remote)==refs
    assert cli(peer,"log","--limit",1)["commits"][0]["id"]==local
    assert (peer/"local-file").read_bytes()==unfinished
    cli(peer,"show","commit:"+upstream,expected=False)
    print(json.dumps({"git_pin":git_pin,"source_commits":len(history),"behind":behind,
        "diverged":result,"working_bytes_and_remote_refs_preserved":True,"remote_commit_not_adopted":True},sort_keys=True))
