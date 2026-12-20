#!/usr/bin/env python3
"""Pair exact history reports on real loose and grouped repositories."""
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
p.add_argument("--native-meter",type=lambda p:Path(p).resolve(strict=True),
               help="compiled s3-holdout-child-usage.c for independent Linux RSS")
a=p.parse_args()
cases=(
    ("ravel",a.ravel_git,"71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"),
    ("ripgrep",a.ripgrep_git,"4ee6dbe422f05025a26388a8a863ba4b99e43bb7"),
)

def call(exe,at,*argv):
    return subprocess.check_output((exe,"--json","--at",at,*map(str,argv)))

def meter(command):
    if a.native_meter is not None:
        began=time.perf_counter_ns()
        child=subprocess.run((a.native_meter,*command),capture_output=True,check=True)
        wall=time.perf_counter_ns()-began
        [line]=[x for x in child.stderr.splitlines() if x.startswith(b"ravel-holdout-usage:")]
        _,rss,cpu=line.split(b":")
        return child.stdout,wall,round(float(cpu)*1e9),int(rss)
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
    with tempfile.TemporaryDirectory(prefix="ravel-log-decode-",dir=a.scratch) as tmp:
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
        testcases=[
            (layout+"_"+kind,at,argv)
            for layout,at in (("loose",owner),("grouped",packed))
            for kind,argv in (
                ("dag",("log","--all-parents","--limit",400)),
                ("path",("log","--all-parents","--limit",400,"--path","Cargo.toml")),
                ("miss",("log","--all-parents","--limit",400,"--path","absent-not-in-history")),
                ("point",("log","--limit",1)),
            )
        ]
        for mode,at,argv in testcases:
            args=("--json","--at",at,*map(str,argv))
            expected=call(a.old,at,*argv)
            assert call(a.candidate,at,*argv)==expected
            parsed=json.loads(expected)
            number=len(parsed["commits"])
            if mode.endswith("_dag"):assert number>=200
            if mode.endswith("_path"):assert 0<number<len(commits)
            if mode.endswith("_miss"):assert number==0
            if mode.endswith("_point"):assert number==1
            digest=hashlib.sha256(expected).hexdigest()
            for i in range(8):
                arms=(("old",a.old),("candidate",a.candidate))
                if (i%2)^a.reverse_first:arms=arms[::-1]
                for tag,exe in arms:
                    data,wall,cpu,rss=meter((exe,*args))
                    assert data==expected,(kind,mode,tag)
                    rows.writerow((kind,mode,i+1,tag,wall,cpu,rss,digest))
            sys.stdout.flush()
