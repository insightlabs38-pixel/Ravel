#!/usr/bin/env python3
"""Paired exact raw Project bank and selected-component restores over loopback S3."""
import argparse
import csv
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute, timed = (helpers[k] for k in ("argv", "digest", "execute", "timed"))
p = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "corpus", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
args = p.parse_args()
endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
assert urllib.parse.urlsplit(endpoint).hostname in ("127.0.0.1", "::1", "localhost")
print("baseline", digest(args.baseline), "candidate", digest(args.candidate),
      "corpus", digest(args.corpus),
      "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", args.scratch],
                                            text=True).strip(), file=sys.stderr)
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("scope","family","logical_file_bytes","pair","order","variant",
                 "elapsed_ns","cpu_s","peak_rss_kib","sha256"))
with tempfile.TemporaryDirectory(dir=args.scratch, prefix="ravel-raw-project-") as name:
    root = Path(name)
    def old(at,*command):
        return execute(argv(args.baseline,at,*command))
    for family,size in (
        ("small", 16 << 10), ("archive-pair",args.corpus.stat().st_size * 2),
        ("legacy-near-cap",63 << 20)
    ):
        source, model = root / "source", root / "model"
        source.mkdir()
        model.mkdir()
        old(source,"init")
        with (source/"download.bin").open("wb") as out:
            left=size
            while left:
                with args.corpus.open("rb") as corpus:
                    while left and (block := corpus.read(min(1 << 20,left))):
                        left -= out.write(block)
        (source/"label").write_text("fixed tiny record\n")
        exact = digest(source/"download.bin")
        old(source,"add","download.bin","label")
        old(source,"commit","-m","Raw Project fixture","--author-name","Fixture",
            "--author-email","fixture@example.test")
        old(model,"project","init","raw-project-holdout")
        old(model,"project","component","add","source","--repo",source,"--mount","source")
        snapshot=old(model,"project","snapshot","create")["snapshot"]["id"]
        config=("remote","s3","--endpoint",endpoint,"--bucket",os.environ["RAVEL_S3_TEST_BUCKET"],
                "--prefix",f"ravel-raw-project-holdout/{uuid.uuid4()}")
        old(model,*config,"init")
        sent=old(model,*config,"project-push","--from",snapshot)["project_transfer"]
        assert sent["snapshot"]==snapshot
        shutil.rmtree(source)
        shutil.rmtree(model)
        for scope in ("whole-project","selected-component"):
            command=("project-clone",) if scope=="whole-project" else (
                "project-clone-component","--component","source")
            for pair in range(6):
                arms=(("stock",args.baseline),("candidate",args.candidate))
                previous=None
                for order,(mode,binary) in enumerate(arms if pair%2==0 else arms[::-1]):
                    dest, files = root / "fresh", root / "files"
                    receipt,elapsed,cpu,rss=timed(argv(binary,root,*config,*command,
                                                       "--project",sent["project"],"--into",dest))
                    if previous is not None:
                        assert receipt==previous
                    previous=receipt
                    if scope=="whole-project":
                        assert receipt["project_transfer"]["snapshot"]==snapshot
                        exact_refs=execute(argv(binary,dest,"project","doctor","--all-refs","--deep"))
                        assert exact_refs["verification"]["refs"]["main"]==snapshot
                        execute(argv(binary,dest,"project","workspace","create","main","--from",snapshot))
                        execute(argv(binary,dest,"project","workspace","materialize","main","--into",files))
                        selected=files/"source"
                    else:
                        assert receipt["projection"]["snapshot"]==snapshot
                        execute(argv(binary,dest,"verify","--deep"))
                        execute(argv(binary,dest,"materialize","--into",files))
                        selected=files
                    actual=digest(selected/"download.bin")
                    assert actual==exact and (selected/"label").read_text()=="fixed tiny record\n"
                    writer.writerow((scope,family,size,pair,order,mode,elapsed,cpu,rss,actual))
                    sys.stdout.flush()
                    shutil.rmtree(dest)
                    shutil.rmtree(files)
