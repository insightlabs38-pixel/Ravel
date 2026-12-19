#!/usr/bin/env python3
"""Measure native Project restore publication without weakening exact closure checks."""
import argparse
import csv
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute = (helpers[k] for k in ("argv", "digest", "execute"))
p = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "corpus", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
p.add_argument("--exclusive-matrix", action="store_true")
args = p.parse_args()
endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
assert urllib.parse.urlsplit(endpoint).hostname in ("127.0.0.1", "::1", "localhost")
print("baseline", digest(args.baseline), "candidate", digest(args.candidate),
      "corpus", digest(args.corpus),
      "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", args.scratch],
                                            text=True).strip(), file=sys.stderr)


def timed(command):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        proc = subprocess.Popen(command, stdout=out, stderr=err)
        _, status, usage = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - start
        proc.returncode = os.waitstatus_to_exitcode(status)
        if proc.returncode:
            err.seek(0)
            raise RuntimeError(err.read().decode())
        out.seek(0)
        return (json.load(out), elapsed, usage.ru_utime + usage.ru_stime,
                usage.ru_maxrss, usage.ru_oublock)


writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("family", "repos", "logical_blob_bytes_per_repo", "pair", "order",
                 "variant", "elapsed_ns", "cpu_s", "peak_rss_kib", "blocks_out", "sha256"))
with tempfile.TemporaryDirectory(dir=args.scratch, prefix="ravel-project-bank-stage-") as name:
    root=Path(name)
    def old(at,*command):
        return execute(argv(args.baseline,at,*command))
    cases = (
        ("tiny-two",2,16 << 10), ("shared-two",2,24 << 20),
        ("disjoint-two",2,24 << 20), ("mixed-two",2,24 << 20),
        ("two-shared-bodies",2,21 << 20),
    ) if args.exclusive_matrix else (
        ("small-one",1,16 << 10), ("raw-one",1,63 << 20), ("shared-two",2,24 << 20),
    )
    for family,nrepo,size in cases:
        model=root/"model"
        model.mkdir()
        old(model,"project","init","native-bank-holdout")
        expected=[]
        shared=None
        for i in range(nrepo):
            source=root/f"source-{i}"
            source.mkdir()
            old(source,"init")
            with (source/"download.bin").open("wb") as out:
                left=size
                while left:
                    with args.corpus.open("rb") as corpus:
                        while left and (block:=corpus.read(min(1 << 20,left))):
                            left -= out.write(block)
            if family in ("tiny-two", "disjoint-two", "mixed-two"):
                with (source/"download.bin").open("r+b") as output:
                    actual = output.read(1)
                    output.seek(0)
                    output.write(bytes((actual[0] ^ i,)))
            if family in ("mixed-two", "two-shared-bodies"):
                with (source/"shared.bin").open("wb") as output:
                    remaining = 18 << 20
                    while remaining:
                        with args.corpus.open("rb") as corpus:
                            while remaining and (block := corpus.read(min(1 << 20, remaining))):
                                remaining -= output.write(block)
                current = digest(source/"shared.bin")
                assert shared is None or shared == current
                shared = current
            (source/"label").write_text(f"verified independent source {i}\n")
            actual=digest(source/"download.bin")
            if expected:
                assert (actual == expected[0]) == (family in ("shared-two", "two-shared-bodies"))
            expected.append(actual)
            old(source,"add","download.bin","label",*(("shared.bin",) if shared else ()))
            old(source,"commit","-m","Raw Project fixture","--author-name","Fixture",
                "--author-email","fixture@example.test")
            old(model,"project","component","add",f"source-{i}","--repo",source,
                "--mount",f"source-{i}")
        snapshot=old(model,"project","snapshot","create")["snapshot"]["id"]
        config=("remote","s3","--endpoint",endpoint,"--bucket",os.environ["RAVEL_S3_TEST_BUCKET"],
                "--prefix",f"ravel-direct-bank-holdout/{uuid.uuid4()}")
        old(model,*config,"init")
        sent=old(model,*config,"project-push","--from",snapshot)["project_transfer"]
        assert sent["snapshot"]==snapshot
        shutil.rmtree(model)
        for i in range(nrepo):
            shutil.rmtree(root/f"source-{i}")
        for pair in range(6):
            arms=(("staged",args.baseline),("candidate",args.candidate))
            previous=None
            for order,(mode,binary) in enumerate(arms if pair%2==0 else arms[::-1]):
                dest, files = root/"fresh", root/"files"
                receipt, elapsed, cpu, rss, blocks = timed(
                    argv(binary,root,*config,"project-clone","--project",sent["project"],"--into",dest))
                if previous is not None:
                    assert receipt==previous,(family,receipt,previous)
                previous=receipt
                assert receipt["project_transfer"]["snapshot"]==snapshot
                assert execute(argv(binary,dest,"project","doctor","--all-refs","--deep"))[
                    "verification"]["refs"]["main"]==snapshot
                execute(argv(binary,dest,"project","workspace","create","held","--from",snapshot))
                execute(argv(binary,dest,"project","workspace","materialize","held","--into",files))
                for i in range(nrepo):
                    selected=files/f"source-{i}"
                    assert digest(selected/"download.bin")==expected[i]
                    if shared:
                        assert digest(selected/"shared.bin")==shared
                    assert (selected/"label").read_text()==f"verified independent source {i}\n"
                if nrepo==2:
                    native=(dest/".ravel-project"/"repositories")
                    pools=list(native.iterdir())
                    assert len(pools)==2
                    matches=[]
                    for repo in pools:
                        candidates=[f for f in (repo/".ravel"/"pool"/"objects").glob("??/*")
                                    if f.is_file() and f.stat().st_size==size+24]
                        assert len(candidates)==1
                        matches.append(candidates[0].stat().st_ino)
                    assert matches[0]!=matches[1]
                    if shared:
                        shared_links = []
                        for repo in pools:
                            candidates = [f for f in (repo/".ravel"/"pool"/"objects").glob("??/*")
                                          if f.is_file() and f.stat().st_size == (18 << 20) + 24]
                            assert len(candidates) == 1
                            shared_links.append(candidates[0].stat().st_ino)
                        assert shared_links[0] != shared_links[1]
                writer.writerow((family,nrepo,size,pair,order,mode,elapsed,cpu,rss,blocks,";".join(expected)))
                sys.stdout.flush()
                shutil.rmtree(dest)
                shutil.rmtree(files)
