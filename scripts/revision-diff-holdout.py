#!/usr/bin/env python3
"""Pair exact native revision diff receipts; exercise nested sparsity and dense flat control."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import sys
import tempfile
import time

helpers = runpy.run_path(str(Path(__file__).with_name("status-holdout.py")))
run = helpers["run"]
generate = helpers["generate"]


def cli(executable,root,*args):
    return run(executable,"--at",root,"--json",*args)


def commit(executable,root,title):
    return json.loads(cli(executable,root,"commit","--author-name","Fixture",
        "--author-email","fixture@example.test","-m",title))["commit"]


def seed(exe, base, case, git_source, revision):
    root=base/"native"
    base.mkdir()
    root.mkdir()
    cli(exe,root,"init")
    paths=[]
    if case=="source":
        source=base/"source"
        source.mkdir()
        for original in generate(source,"source",git_source,revision):
            path=Path("top")/original.relative_to(source)
            (root/path).parent.mkdir(parents=True,exist_ok=True)
            shutil.copy2(original,root/path)
            paths.append(path)
        changed=[Path("top/src/diff.rs")]
    elif case=="nested":
        for i in range(3072):
            path=Path("top")/f"group-{i%32:02d}"/f"file-{i:04d}"
            (root/path).parent.mkdir(parents=True,exist_ok=True)
            (root/path).write_text(f"text {i:04d}\nunchanged\n")
            paths.append(path)
        changed=[paths[0], paths[32]]
    else:
        for i in range(512):
            path=Path(f"flat-{i:04d}")
            (root/path).write_text(f"text {i:04d}\nunchanged\n")
            paths.append(path)
        changed=paths
    cli(exe,root,"add",*paths)
    base_commit=commit(exe,root,"first")
    for path in changed:
        with (root/path).open("ab") as stream:
            stream.write(b"new independent line\n")
    cli(exe,root,"add",*changed)
    next_commit=commit(exe,root,"second")
    return root,base_commit,next_commit,len(changed)


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--before",type=Path,required=True)
    p.add_argument("--after",type=Path,required=True)
    p.add_argument("--git-source",type=Path,required=True)
    p.add_argument("--revision",required=True)
    p.add_argument("--scratch",type=Path,required=True)
    p.add_argument("--rounds",type=int,default=8)
    args=p.parse_args()
    before,after=args.before.resolve(),args.after.resolve()
    if hashlib.sha256(before.read_bytes()).digest()==hashlib.sha256(after.read_bytes()).digest():
        raise ValueError("paired measurements need distinct images")
    out=csv.writer(sys.stdout)
    out.writerow(("family","round","mode","milliseconds","exact_json_sha256"))
    with tempfile.TemporaryDirectory(prefix="ravel-revision-diff-",dir=args.scratch) as tmp:
        holder=Path(tmp)
        for case in ("source","nested","dense-flat"):
            repo,old,new,count=seed(before,holder/case,case,args.git_source,args.revision)
            for scenario,dest,expected_count in (("changed",new,count),("same",old,0)):
                command=("diff","--from",old,"--to",dest,"--stat")
                exact=cli(before,repo,*command)
                assert len(json.loads(exact)["paths"])==expected_count
                assert cli(after,repo,*command)==exact
                checksum=hashlib.sha256(exact).hexdigest()
                for n in range(args.rounds):
                    for mode,executable in (("before",before),("after",after))[::1 if n%2==0 else -1]:
                        started=time.perf_counter_ns()
                        receipt=cli(executable,repo,*command)
                        elapsed=(time.perf_counter_ns()-started)/1e6
                        if receipt!=exact:
                            raise RuntimeError(f"{case}/{scenario} receipt changed")
                        out.writerow((f"{case}-{scenario}",n+1,mode,f"{elapsed:.3f}",checksum))
                sys.stdout.flush()


if __name__=="__main__":
    main()
