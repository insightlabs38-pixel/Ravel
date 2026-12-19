#!/usr/bin/env python3
"""Paired native archive restores with identical input and deep proof per trial."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "LC_ALL": "C"}


def cmd(tool, where, *args):
    return [str(tool),"--json","--at",str(where),*args]


def invoke(args):
    return subprocess.run(args,check=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=ENV).stdout


def cli(tool, where, *args):
    return json.loads(invoke(cmd(tool,where,*args)))


def timed(args):
    with tempfile.TemporaryFile() as out,tempfile.TemporaryFile() as err:
        start=time.perf_counter_ns()
        job=subprocess.Popen(args,env=ENV,stdout=out,stderr=err)
        _,status,usage=os.wait4(job.pid,0)
        ns=time.perf_counter_ns()-start
        job.returncode=os.waitstatus_to_exitcode(status)
        out.seek(0);err.seek(0)
        data,diagnostic=out.read(),err.read()
        if job.returncode:
            raise subprocess.CalledProcessError(job.returncode,args,data,diagnostic)
        return json.loads(data),ns,usage


def setup(tool, git_source, pin, root, native, family):
    git=root/"git.git"
    if family=="actual":
        invoke(["git","-c","protocol.file.allow=always","clone","--quiet","--bare",
                "--single-branch","--no-tags","--no-local","-b","develop",str(git_source),str(git)])
        invoke(["git","-C",str(git),"update-ref","refs/heads/develop",pin])
        invoke(["git","-C",str(git),"branch","base",pin+"~16"])
        invoke(["git","-C",str(git),"tag","typed-base",pin+"~16"])
        cli(tool,root,"git","import",str(git),"--into",str(native))
        shutil.rmtree(git)
        return
    native.mkdir()
    cli(tool,native,"init")
    names=[]
    for i in range(528 if family=="mixed" else 6):
        name=f"archive-{i:04}.bin"
        size=((4<<20) if i<4 else 1024) if family=="mixed" else (2<<20)
        (native/name).write_bytes(hashlib.shake_256(f"native archive fixture {i}".encode()).digest(size))
        names.append(name)
    cli(tool,native,"add",*names)
    cli(tool,native,"commit","-m","initial archive fixture","--author-name","Fixture",
        "--author-email","fixture@example.test")


def bench(before,after,git,pin,scratch,rounds):
    models={"before":before,"after":after}
    writer=csv.writer(sys.stdout,lineterminator="\n")
    writer.writerow(("family","archive","pair","variant","elapsed_ns","cpu_s",
                     "max_rss_kib","exact_head","logical_payload","objects"))
    for label,tool in models.items():
        with tool.open("rb") as file:
            print(label,hashlib.file_digest(file,"sha256").hexdigest(),
                  invoke([str(tool),"--json","build-info"]).decode().strip(),file=sys.stderr)
    print(f"source={pin} fs={invoke(['findmnt','-n','-o','FSTYPE','-T',str(scratch)]).decode().strip()}",
          file=sys.stderr)
    for family in ["actual","mixed","few_large"]:
        with tempfile.TemporaryDirectory(prefix="ravel-wide-restore-",dir=scratch) as d:
            root=Path(d)
            native=root/"native"
            setup(before,git,pin,root,native,family)
            objects=cli(before,native,"verify","--deep")["verification"]["objects"]
            exact=cli(before,native,"log","--limit","1")["commits"][0]["id"]
            for mode in (["raw","compact","named-compact"] if family=="actual" else ["compact"]):
                archive=root/mode
                options=["--compact"] if mode!="raw" else []
                writer_op,restore_op,field=(("write-refs","restore-refs","archive") if mode=="named-compact"
                                           else ("write","restore","bundle"))
                cli(before,native,"bundle",writer_op,"--into",str(archive),*options)
            shutil.rmtree(native)
            for mode in (["raw","compact","named-compact"] if family=="actual" else ["compact"]):
                source=root/mode
                expected=None
                operation="restore-refs" if mode=="named-compact" else "restore"
                field="archive" if mode=="named-compact" else "bundle"
                for i in range(rounds):
                    for variant in (("before","after") if i%2==0 else ("after","before")):
                        destination=root/"restore"
                        result,elapsed,usage=timed(cmd(models[variant],root,"bundle",operation,
                                                       str(source),"--into",str(destination)))
                        receipt=result[field]
                        if expected is None:
                            expected=receipt
                        assert receipt==expected
                        assert cli(before,destination,"log","--limit","1")["commits"][0]["id"]==exact
                        assert cli(before,destination,"verify","--deep")["verification"]["objects"]==objects
                        writer.writerow((family,mode,i+1,variant,elapsed,
                                         f"{usage.ru_utime+usage.ru_stime:.6f}",usage.ru_maxrss,
                                         exact,receipt["payload_bytes"],receipt["objects"]))
                        sys.stdout.flush()
                        shutil.rmtree(destination)
                source.unlink()


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("before",type=Path);p.add_argument("after",type=Path);p.add_argument("source",type=Path)
    p.add_argument("pin");p.add_argument("scratch",type=Path);p.add_argument("--rounds",type=int,default=6)
    a=p.parse_args()
    if not sys.platform.startswith("linux") or a.rounds<4:
        p.error("Linux wait4 accounting and at least four alternating pairs required")
    try:
        bench(a.before.resolve(),a.after.resolve(),a.source.resolve(),a.pin,a.scratch.resolve(),a.rounds)
    except subprocess.CalledProcessError as error:
        sys.stderr.buffer.write(error.stderr)
        raise


if __name__=="__main__":
    main()
