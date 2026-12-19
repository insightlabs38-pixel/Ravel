#!/usr/bin/env python3
"""Prepare exact version series and measure like-for-like self-contained Git packs."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time

SAFE_GIT = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
MAX_BYTES = 32 << 20


def git(*args, stdin=None):
    return subprocess.check_output(["git", *args], input=stdin, env=SAFE_GIT)


def add_series(root, name, values):
    rootdir = root / name
    seen = set()
    count = 0
    manifest = []
    for ident, body in values:
        if len(body) > MAX_BYTES:
            raise ValueError(f"{ident} exceeds the trial record limit")
        digest = hashlib.sha256(body).hexdigest()
        if digest in seen:
            continue
        seen.add(digest)
        rootdir.mkdir(exist_ok=True)
        relative = Path(name) / f"{count:03d}.blob"
        (root / relative).write_bytes(body)
        manifest.append((relative.as_posix(), ident, len(body), digest))
        count += 1
    if count < 2:
        raise ValueError(f"{name} did not contain a version series")
    return manifest


def sources(git_root, revision, paths, largest):
    lineage = git("-C", git_root, "log", "--first-parent", f"-{largest}", "--format=%H",
                  revision, "--", paths).decode().splitlines()
    return [(f"{sha}:{paths}", git("-C", git_root, "show", f"{sha}:{paths}")) for sha in reversed(lineage)]


def data(args):
    root = args.output
    root.mkdir()
    summary = []
    for path in ("src/impact.rs", "src/host_run.rs", "src/project_workspace.rs", "src/pack_catalog.rs"):
        family = "source-" + Path(path).stem
        summary += add_series(root, family, sources(args.git_root, args.revision, path, args.versions))
    if args.packages:
        packages, binaries = [], []
        for package in args.packages:
            packages.append((package.name, package.read_bytes()))
            with tarfile.open(package, "r:gz") as archive:
                item = archive.extractfile("ravel/ravel")
                binaries.append((package.name + ":ravel/ravel", item.read(MAX_BYTES + 1)))
        summary += add_series(root, "linux-elf", binaries)
        summary += add_series(root, "compressed-archives", packages)
    if args.sqlite:
        exact = ("3450000", "3460000", "3470000")
        summary += add_series(root, "sqlite-amalgamations", [
            (f"sqlite-{v}.c", (args.sqlite / f"sqlite-{v}.c").read_bytes()) for v in exact
        ])
    summary += add_series(root,"independent-data",[
        (f"deterministic-seed-{i}",hashlib.shake_256(f"ravel-delta-held-{i}".encode()).digest(1<<20))
        for i in range(6)
    ])
    with (root/"CORPUS.csv").open("w",newline="") as file:
        out=csv.writer(file)
        out.writerow(("path","identity","bytes","sha256"))
        out.writerows(summary)


def git_baseline(args):
    out=csv.writer(sys.stdout)
    out.writerow(("family","retention","roots","pack_and_index_bytes","allocated_bytes","encode_ms"))
    for family in sorted(p for p in args.corpus.iterdir() if p.is_dir()):
        with tempfile.TemporaryDirectory(prefix="ravel-git-pack-",dir=args.scratch) as temp:
            base=Path(temp)
            repo=base/"objects.git"
            git("init","--quiet","--bare","--object-format=sha1",repo)
            versions=sorted(family.glob("*.blob"))
            ids=[git("--git-dir",repo,"hash-object","-w","--",f).strip() for f in versions]
            cases = (("all", ids), ("last-four-repacked", ids[-4:]),
                     ("last-repacked", ids[-1:]),
                     ("mixed-pins-repacked", [ids[i] for i in sorted({0,len(ids)//2,len(ids)-1})]))
            for name, selected in cases:
                size=len(selected)
                start=time.perf_counter_ns()
                identity=git(
                    "--git-dir",repo,"pack-objects","--quiet","--window=4","--depth=1",
                    "--threads=1",str(base/name),stdin=b"\n".join(selected)+b"\n"
                ).decode().strip()
                elapsed=(time.perf_counter_ns()-start)/1e6
                pack,index=(base/f"{name}-{identity}.{suffix}" for suffix in ("pack","idx"))
                git("--git-dir",repo,"verify-pack",index)
                out.writerow((family.name,name,size,pack.stat().st_size+index.stat().st_size,
                              (pack.stat().st_blocks+index.stat().st_blocks)*512,f"{elapsed:.3f}"))
                for path in (pack,index):
                    path.unlink()
                sys.stdout.flush()


if __name__ == "__main__":
    p=argparse.ArgumentParser(description=__doc__)
    op=p.add_subparsers(dest="mode",required=True)
    make=op.add_parser("prepare")
    make.add_argument("--git-root",type=Path,required=True)
    make.add_argument("--revision",required=True)
    make.add_argument("--output",type=Path,required=True)
    make.add_argument("--versions",type=int,default=8)
    make.add_argument("--packages",nargs="*",type=Path)
    make.add_argument("--sqlite",type=Path)
    measure=op.add_parser("git")
    measure.add_argument("--corpus",type=Path,required=True)
    measure.add_argument("--scratch",type=Path,required=True)
    args=p.parse_args()
    if args.mode=="prepare":
        data(args)
    else:
        git_baseline(args)
