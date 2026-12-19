#!/usr/bin/env python3
"""Verify compact and raw native bundle receipts and separate footprint/CPU."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
       "LC_ALL": "C"}


def invoke(cmd, check=True):
    return subprocess.run(cmd, check=check, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=ENV)


def timed(args):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter_ns()
    result = invoke(args)
    elapsed = time.perf_counter_ns() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime
    return json.loads(result.stdout), elapsed, cpu


def bench(exe, old, source, pin, scratch, rounds, named):
    write, restore, receipt_key = (
        ("write-refs", "restore-refs", "archive") if named else ("write", "restore", "bundle")
    )
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family","round","variant","operation","elapsed_ns","cpu_ms",
                  "file_bytes","allocated_bytes","objects","logical_payload","exact_commit"))
    with exe.open("rb") as handle:
        print(f"binary={hashlib.file_digest(handle,'sha256').hexdigest()}; "
              f"source={pin}; fs={invoke(['findmnt','-n','-o','FSTYPE','-T',str(scratch)]).stdout.decode().strip()}",
              file=sys.stderr)
    for family in ["actual_history","incompressible"]:
        with tempfile.TemporaryDirectory(prefix="ravel-bundle-codec-",dir=scratch) as name:
            root=Path(name)
            native=root/"native"
            def cmd(at,*args,binary=exe):
                return [str(binary),"--json","--at",str(at),*args]
            def cli(at,*args,binary=exe):
                return json.loads(invoke(cmd(at,*args,binary=binary)).stdout)
            if family=="actual_history":
                git=root/"git.git"
                invoke(["git","-c","protocol.file.allow=always","clone","--quiet","--bare",
                        "--single-branch","--no-tags","--no-local","-b","develop",str(source),str(git)])
                invoke(["git","-C",str(git),"update-ref","refs/heads/develop",pin])
                if named:
                    invoke(["git","-C",str(git),"branch","earlier",pin+"~16"])
                    invoke(["git","-C",str(git),"tag","archive-tag",pin])
                cli(root,"git","import",str(git),"--into",str(native))
                shutil.rmtree(git)
            else:
                native.mkdir()
                cli(native,"init")
                payload=native/"entropy"
                with payload.open("wb") as handle:
                    for chunk in range(256):
                        handle.write(hashlib.shake_256(f"ravel-incompressible-control:{chunk}".encode()).digest(65536))
                cli(native,"add","entropy")
                cli(native,"commit","-m","one independent random payload",
                    "--author-name","Fixture","--author-email","fixture@example.test")
            base_objects=cli(native,"verify","--deep")["verification"]["objects"]
            exact_tip=cli(native,"log","--limit","1")["commits"][0]["id"]
            expected={}
            def archive_info(archive, body):
                info=archive.stat()
                return [info.st_size,info.st_blocks*512,body["objects"],
                        body["payload_bytes"],exact_tip]
            for i in range(rounds):
                for mode in (("raw","compact") if i % 2==0 else ("compact","raw")):
                    archive=root/f"{mode}.bundle"
                    switches=["--compact"] if mode=="compact" else []
                    receipt, elapsed, cpu=timed(cmd(native,"bundle",write,"--into",str(archive),*switches))
                    body=receipt[receipt_key]
                    if not expected:
                        expected=body
                    assert expected==body
                    out.writerow((family,i+1,mode,"write",elapsed,f"{cpu*1000:.3f}",*archive_info(archive,body)))
                    if i==0 and mode=="raw":
                        check=root/"old-raw"
                        cli(native,"bundle",write,"--into",str(check),binary=old)
                        with check.open("rb") as left, archive.open("rb") as right:
                            assert hashlib.file_digest(left,"sha256").digest()==hashlib.file_digest(right,"sha256").digest()
                        check.unlink()
                    if i==0 and mode=="compact":
                        refusal=invoke(cmd(root,"bundle",restore,str(archive),
                                           "--into",str(root/"legacy-refusal"),binary=old),check=False)
                        assert refusal.returncode!=0 and not (root/"legacy-refusal").exists()
                        if named:
                            assert b"unsupported repository named-ref archive version" in refusal.stderr
                        else:
                            assert b"unsupported native bundle version" in refusal.stderr
                    sys.stdout.flush()
                    archive.unlink()
            for mode in ("raw","compact"):
                switches=["--compact"] if mode=="compact" else []
                result=cli(native,"bundle",write,"--into",str(root/f"{mode}.bundle"),*switches)
                assert result[receipt_key]==expected
            # No source pool is needed for independent restore, and retiring
            # the private fixture here keeps peak scratch bounded.
            shutil.rmtree(native)
            for i in range(rounds):
                for mode in (("raw","compact") if i % 2==0 else ("compact","raw")):
                    archive=root/f"{mode}.bundle"
                    output=root/f"{mode}-restore"
                    obtained,elapsed,cpu=timed(cmd(root,"bundle",restore,str(archive),"--into",str(output)))
                    assert obtained[receipt_key]==expected
                    assert cli(output,"verify","--deep")["verification"]["objects"]==base_objects
                    h=cli(output,"log","--limit","1")["commits"][0]["id"]
                    assert h==exact_tip
                    out.writerow((family,i+1,mode,"restore",elapsed,f"{cpu*1000:.3f}",
                                  *archive_info(archive,expected)))
                    sys.stdout.flush()
                    shutil.rmtree(output)



def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary",type=Path)
    parser.add_argument("old_raw",type=Path)
    parser.add_argument("source",type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch",type=Path)
    parser.add_argument("--rounds",type=int,default=6)
    parser.add_argument("--named-refs",action="store_true")
    a=parser.parse_args()
    if a.rounds<4:
        parser.error("at least four rotated rounds are required")
    try:
        bench(a.binary.resolve(),a.old_raw.resolve(),a.source.resolve(),a.pin,a.scratch.resolve(),a.rounds,a.named_refs)
    except subprocess.CalledProcessError as error:
        sys.stderr.buffer.write(error.stderr)
        raise


if __name__=="__main__":
    main()
