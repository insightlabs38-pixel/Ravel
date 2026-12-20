#!/usr/bin/env python3
"""Pair exact ancestry receipts on real loose and grouped repositories."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

p=argparse.ArgumentParser(description=__doc__)
for name in ("old","candidate","ravel_git","ripgrep_git","scratch"):
    p.add_argument(name,type=lambda s:Path(s).resolve(strict=True))
p.add_argument("--reverse-first",action="store_true")
a=p.parse_args()
cases=(
    ("ravel",a.ravel_git,"71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"),
    ("ripgrep",a.ripgrep_git,"4ee6dbe422f05025a26388a8a863ba4b99e43bb7"),
)

def call(exe,at,*argv):
    return subprocess.check_output((exe,"--json","--at",at,*map(str,argv)))

def meter(command):
    with tempfile.TemporaryFile() as out,tempfile.TemporaryFile() as err:
        began=time.perf_counter_ns()
        process=subprocess.Popen(command,stdout=out,stderr=err)
        _,status,usage=os.wait4(process.pid,0)
        wall=time.perf_counter_ns()-began
        process.returncode=os.waitstatus_to_exitcode(status)
        if process.returncode:
            err.seek(0)
            raise RuntimeError(err.read().decode(errors="replace"))
        out.seek(0)
        return out.read(),wall,round((usage.ru_utime+usage.ru_stime)*1e9),usage.ru_maxrss

assert hashlib.sha256(a.old.read_bytes()).digest()!=hashlib.sha256(a.candidate.read_bytes()).digest()
rows=csv.writer(sys.stdout,lineterminator="\n")
rows.writerow(("history","mode","round","binary","wall_ns","cpu_ns","rss_kib","receipt_sha256"))
for kind,source,pin in cases:
    with tempfile.TemporaryDirectory(prefix="ravel-ancestry-decode-",dir=a.scratch) as tmp:
        root=Path(tmp)
        bare,owner,remote,packed=(root/s for s in ("bare","owner","remote","packed"))
        subprocess.run(["git","-c","protocol.file.allow=always","clone","--bare","--no-local",
                        "--quiet",source,bare],check=True)
        tip=pin
        if kind=="ripgrep":
            # Reuse the established portable-tip fixture: retain ancestry,
            # remove exactly the unsupported working-tip symlink.
            env=dict(os.environ,GIT_INDEX_FILE=str(root/"fixture.index"),
                     GIT_AUTHOR_NAME="Fixture",GIT_AUTHOR_EMAIL="fixture@example.test",
                     GIT_COMMITTER_NAME="Fixture",GIT_COMMITTER_EMAIL="fixture@example.test",
                     GIT_AUTHOR_DATE="2026-12-19T18:00:00Z",GIT_COMMITTER_DATE="2026-12-19T18:00:00Z")
            git=["git","-C",bare]
            listing=subprocess.check_output([*git,"ls-tree","-rz",pin])
            links=[r.split(b"\t",1)[1] for r in listing.split(b"\0") if r.startswith(b"120000 ")]
            assert links==[b"HomebrewFormula"],links
            subprocess.run([*git,"read-tree",pin],env=env,check=True)
            subprocess.run([*git,"update-index","--index-info"],env=env,check=True,
                           input=b"0 "+b"0"*len(pin)+b"\t"+links[0]+b"\n")
            tree=subprocess.check_output([*git,"write-tree"],env=env,text=True).strip()
            tip=subprocess.check_output([*git,"commit-tree",tree,"-p",pin],
                input="portable tip for exact clone holdout\n",env=env,text=True).strip()
            assert tip=="6b919103802a95c56393c260df1288fdc51ca893",tip
        subprocess.run(["git","-C",bare,"update-ref","refs/heads/bench-source",tip],check=True)
        call(a.old,root,"git","import",bare,"--branch","bench-source","--into",owner)
        print(f"{kind} ancestry under exact working pin {tip}",file=sys.stderr)
        commits=json.loads(call(a.old,owner,"log","--limit",400))["commits"]
        assert len(commits)>=200
        call(a.old,root,"remote","init",remote)
        call(a.old,owner,"remote","push",remote)
        packed_receipt=json.loads(call(a.old,root,"remote","clone",remote,"--packed","--into",packed))
        assert packed_receipt["metadata_pack"]["records"]>=512,packed_receipt
        (packed/"status-probe").write_bytes(b"one local Commit for the ancestor walk")
        call(a.old,packed,"add","status-probe")
        call(a.old,packed,"commit","-m","local edit","--author-name","Fixture","--author-email","fixture@example.invalid")
        common=commits[43]["id"]
        testcases=[
            ("loose_base",owner,("merge-base","@",f"commit:{common}")),
            ("packed_base",packed,("merge-base","@",f"commit:{common}")),
            ("mixed_remote",packed,("remote","compare",remote)),
        ]
        for mode,at,argv in testcases:
            args=("--json","--at",at,*argv)
            expected=call(a.old,at,*argv)
            assert call(a.candidate,at,*argv)==expected
            parsed=json.loads(expected)
            if mode=="mixed_remote":
                assert parsed["comparison"]["local_only"]==1 and parsed["comparison"]["remote_only"]==0
            else:
                assert common in expected.decode()
            digest=hashlib.sha256(expected).hexdigest()
            for i in range(10):
                arms=(("old",a.old),("candidate",a.candidate))
                if (i%2)^a.reverse_first:arms=arms[::-1]
                for tag,exe in arms:
                    data,wall,cpu,rss=meter((exe,*args))
                    assert data==expected,(kind,mode,tag)
                    rows.writerow((kind,mode,i+1,tag,wall,cpu,rss,digest))
            sys.stdout.flush()
