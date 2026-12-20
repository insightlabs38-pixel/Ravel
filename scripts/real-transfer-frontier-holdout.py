#!/usr/bin/env python3
"""Compare exact local incremental push/fetch over real Git histories."""
import argparse
import filecmp
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def call(bin, at, *args):
    done = subprocess.run([bin, "--at", at, "--json", *args], capture_output=True, text=True)
    if done.returncode:
        raise RuntimeError((args, done.stdout, done.stderr))
    return json.loads(done.stdout)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], text=True).strip()


def measure(bins, label, repo, scratch, pairs):
    branch = git(repo, "symbolic-ref", "--short", "HEAD")
    base_git = git(repo, "rev-parse", "HEAD~16")
    tip_git = git(repo, "rev-parse", "HEAD")
    with tempfile.TemporaryDirectory(prefix=f"ravel-transfer-{label}-", dir=scratch) as path:
        root=Path(path)
        source = root / "source"
        seed = root / "seed"
        receiver = root / "receiver"
        old = bins["baseline"]
        imported = call(old, root, "git", "import", repo, "--branch", branch, "--preserve-signed", "--into", source)["import"]
        base = call(old, source, "git", "map", base_git)["native"]
        tip = call(old, source, "git", "map", tip_git)["native"]
        call(old, root, "remote", "init", seed)
        call(old, source, "remote", "push", seed, "--from", f"commit:{base}", "--branch", "main")
        receiver.mkdir()
        call(old, receiver, "init")
        call(old, receiver, "remote", "fetch", seed, "--branch", "main",
            "--expect-head", base, "--into", "base-tracking")

        def one(key, index):
            bin=bins[key]
            with tempfile.TemporaryDirectory(prefix=f"round-{index}-", dir=root) as directory:
                directory=Path(directory)
                remote=directory/"remote"
                native=directory/"local"
                shutil.copytree(seed,remote)
                shutil.copytree(receiver,native)
                start=time.monotonic()
                pushed=call(bin,source,"remote","push",remote,"--from",f"commit:{tip}","--branch","main","--expect",base)["transfer"]
                push_ms=round((time.monotonic()-start)*1000,3)
                start=time.monotonic()
                fetched=call(bin,native,"remote","fetch",remote,"--branch","main","--into","incoming","--base",base,"--expect-head",tip)["transfer"]
                fetch_ms=round((time.monotonic()-start)*1000,3)
                assert pushed["commit"]==fetched["commit"]==tip and pushed["base"]==fetched["base"]==base
                assert call(bin,native,"show","branch:incoming")["id"]==tip
                names=["objects","payload_bytes","commit","base"]
                push_receipt={name:pushed[name] for name in names}
                fetch_receipt={name:fetched[name] for name in names}
                counts = call(bin,native,"verify","--deep")["verification"]["objects"] if index==0 else None
                return dict(push_ms=push_ms,fetch_ms=fetch_ms,push=push_receipt,fetch=fetch_receipt,deep_counts=counts)

        for i in range(pairs):
            order=["baseline","candidate"]
            if i%2: order.reverse()
            rows={key:one(key,i) for key in order}
            assert rows["baseline"]["push"]==rows["candidate"]["push"]
            assert rows["baseline"]["fetch"]==rows["candidate"]["fetch"]
            assert rows["baseline"]["deep_counts"]==rows["candidate"]["deep_counts"]
            print(json.dumps(dict(cohort=label,base_git=base_git,tip_git=tip_git,
                git_object_format=git(repo,"rev-parse","--show-object-format"),
                imported_objects=imported["mapped_objects"],pair=i,order=order,**rows),sort_keys=True),flush=True)


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline",type=Path)
    p.add_argument("candidate",type=Path)
    p.add_argument("scratch",type=Path)
    p.add_argument("repositories",nargs="+",help="LABEL=GIT_PATH; HEAD must name a complete branch")
    p.add_argument("--pairs",type=int,default=6)
    args=p.parse_args()
    bins=dict(baseline=args.baseline.resolve(),candidate=args.candidate.resolve())
    if filecmp.cmp(bins["baseline"], bins["candidate"], shallow=False):
        p.error("use two independently built binaries")
    for assignment in args.repositories:
        label,path=assignment.split("=",1)
        measure(bins,label,Path(path).resolve(),args.scratch.resolve(),args.pairs)


if __name__=="__main__":
    main()
