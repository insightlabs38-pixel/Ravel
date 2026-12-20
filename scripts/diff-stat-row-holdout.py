#!/usr/bin/env python3
"""Measure exact stats/patch parity for rolling LCS rows on Linux."""
import csv
import hashlib
import json
from pathlib import Path
from itertools import permutations
import subprocess
import sys
import tempfile
import time

old,new,git_repo,scratch,meter=map(lambda x: Path(x).resolve(strict=True),sys.argv[1:6])
reverse="--reverse-first" in sys.argv[6:]
third=(Path(sys.argv[sys.argv.index("--word-variant")+1]).resolve(strict=True)
       if "--word-variant" in sys.argv[6:] else None)
arms=(("old",old),("row",new),("words",third)) if third else (("old",old),("candidate",new))
ripgrep = "--ripgrep-history" in sys.argv[6:]
if ripgrep:
    branch = "compat-holdout"
    pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
    before = "3550f2e29af3a3a56f0f8f7e76ef07ef5f1c8600"
else:
    branch = "develop"
    pin = "b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"
    before = "6372a6d010acac915d7a0bfb41cee790091c57c1be5823965d7f59d9bdffc500"

def call(tool,at,*argv):
    return subprocess.check_output([tool,"--json","--at",at,*argv])

def meter_call(tool,at,argv):
    begin=time.perf_counter_ns()
    result=subprocess.run([meter,tool,"--json","--at",at,*argv],capture_output=True,check=True)
    elapsed=time.perf_counter_ns()-begin
    [usage]=[s for s in result.stderr.splitlines() if s.startswith(b"ravel-holdout-usage:")]
    _,rss,cpu=usage.split(b":")
    return result.stdout,elapsed,float(cpu),int(rss)

def create_repo(root,label,first,last):
    path=root/label
    path.mkdir()
    call(old,path,"init")
    author=("--author-name","Fixture","--author-email","fixture@example.test")
    (path/"sample.txt").write_bytes(first)
    call(old,path,"add","sample.txt")
    call(old,path,"commit",*author,"-m","first")
    call(old,path,"branch","before")
    (path/"sample.txt").write_bytes(last)
    call(old,path,"add","sample.txt")
    call(old,path,"commit",*author,"-m","last")
    return path

out=csv.writer(sys.stdout,lineterminator="\n")
out.writerow(("family","pair","order","arm","wall_ns","cpu_s","rss_kib","sha256"))
for _,tool in arms:
    with tool.open("rb") as f:
        print(tool.name,hashlib.file_digest(f,"sha256").hexdigest(),file=sys.stderr)
with tempfile.TemporaryDirectory(prefix="diff-stat-rows-",dir=scratch) as d:
    root=Path(d)
    donor=root/"donor"
    history=root/"native"
    subprocess.run(["git","clone","-q","--bare","--single-branch","--no-tags","--no-local",
                    "-b",branch,git_repo,donor],check=True)
    g=["git","-C",donor]
    subprocess.run([*g,"update-ref",f"refs/heads/{branch}",pin],check=True)
    subprocess.run([*g,"update-ref","refs/heads/before",before],check=True)
    call(old,root,"git","import",donor,"--into",history)
    cmd=("diff","--from","before","--to","@")
    if ripgrep:
        cases = (
            ("ripgrep_real_16_stats", history, (*cmd,"--stat")),
            ("ripgrep_real_16_patch", history, cmd),
        )
    else:
        sample=lambda rev,path: subprocess.check_output([*g,"show",f"{rev}:{path}"]).splitlines(keepends=True)
        a=sample(before,"src/main.rs")
        b=sample(pin,"src/repository.rs")
        # Real Rust source lines, but intentionally use different files to
        # exercise dense statistics with an admitted near-cap matrix.
        dense=create_repo(root,"dense",b"".join(a[:950]),b"".join(b[:950]))
        sparse_b=a[:1200].copy()
        assert len(sparse_b)==1200
        for i in (30,400,820,1050):
            sparse_b[i]=b"// exact fixture line replacement\n"
        sparse=create_repo(root,"sparse",b"".join(a[:1200]),b"".join(sparse_b))
        tiny=create_repo(root,"tiny",b"keep\nold\n",b"keep\nnew\n")
        one_sided=create_repo(root,"one-sided",b"",b"".join(a[:800]))
        cases = (

            ("ravel_real_16",history,(*cmd,"--stat")),("dense_stat",dense,(*cmd,"--stat")),
            ("dense_patch",dense,cmd),("sparse_stat",sparse,(*cmd,"--stat")),
            ("small_stat",tiny,(*cmd,"--stat")),("one_sided_stat",one_sided,(*cmd,"--stat")),
        )
    for label,path,argv in cases:
        expected=call(old,path,*argv)
        assert all(expected==call(tool,path,*argv) for _,tool in arms[1:])
        assert json.loads(expected)["paths"],label
        if label in ("dense_stat","sparse_stat"):
            row=json.loads(expected)["paths"][0]["text"]
            assert row["kind"]=="text" and row["inserted"]>0 and row["deleted"]>0,row
        if label=="ravel_real_16":
            rows=json.loads(expected)["paths"]
            assert len({path for row in rows for path in (row["path"],row.get("prior_path")) if path})==78
        digest=hashlib.sha256(expected).hexdigest()
        orders=tuple(permutations(arms))
        if reverse:
            orders=orders[::-1]
        for i in range(12 if third else 8):
            for order,(arm,tool) in enumerate(orders[i%len(orders)],1):
                got,wall,cpu,rss=meter_call(tool,path,argv)
                assert got==expected,(label,arm)
                out.writerow((label,i+1,order,arm,wall,cpu,rss,digest))
            sys.stdout.flush()
