#!/usr/bin/env python3
"""Exact raw standalone clones over a disposable loopback RustFS provider."""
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
csvout = csv.writer(sys.stdout, lineterminator="\n")
csvout.writerow(("family","logical_bytes","pair","order","variant","elapsed_ns","cpu_s",
                 "peak_rss_kib","receipt_object_bytes","sha256"))
with tempfile.TemporaryDirectory(dir=args.scratch, prefix="ravel-raw-clone-") as name:
    root = Path(name)
    def old(at,*command):
        return execute(argv(args.baseline,at,*command))
    for family,size in (
        ("small", 16 << 10), ("archive-pair",args.corpus.stat().st_size * 2),
        ("legacy-near-cap",63 << 20)
    ):
        source = root / "source"
        source.mkdir()
        old(source,"init")
        with (source/"download.bin").open("wb") as out:
            left = size
            while left:
                with args.corpus.open("rb") as corpus:
                    while left and (block := corpus.read(min(1 << 20,left))):
                        left -= out.write(block)
        (source/"label").write_text("fixed tiny record\n")
        exact = digest(source/"download.bin")
        old(source,"add","download.bin","label")
        old(source,"commit","-m","Ravel loopback raw fixture","--author-name","Fixture",
            "--author-email","fixture@example.test")
        config=("remote","s3","--endpoint",endpoint,"--bucket",os.environ["RAVEL_S3_TEST_BUCKET"],
                "--prefix",f"ravel-raw-clone-holdout/{uuid.uuid4()}")
        old(source,*config,"init")
        sent = old(source,*config,"push")["transfer"]
        assert size <= sent["payload_bytes"] < size+4096,sent
        shutil.rmtree(source)
        for pair in range(6):
            arms=(("stock",args.baseline),("candidate",args.candidate))
            previous=None
            for order,(mode,binary) in enumerate(arms if pair%2==0 else arms[::-1]):
                dest=root/"fresh"
                receipt,elapsed,cpu,rss=timed(argv(binary,root,*config,"clone","--into",dest))
                assert receipt["transfer"]["commit"]==sent["commit"]
                if previous is not None:
                    assert receipt==previous
                previous=receipt
                actual=digest(dest/"download.bin")
                assert actual==exact and (dest/"label").read_text()=="fixed tiny record\n"
                verified=execute(argv(binary,dest,"verify","--deep"))
                assert verified["verification"]["objects"]["blobs"]==2
                csvout.writerow((family,size,pair,order,mode,elapsed,cpu,rss,
                                 receipt["transfer"]["payload_bytes"],actual))
                sys.stdout.flush()
                shutil.rmtree(dest)
