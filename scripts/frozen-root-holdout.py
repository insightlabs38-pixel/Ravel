#!/usr/bin/env python3
"""Track global root-capture scope, reservation time, and ordinary audit parity."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
       "LC_ALL": "C"}


def run(cmd, check=True):
    return subprocess.run(cmd, check=check, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=ENV)


def measure(binary, source, pin, scratch, pairs):
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("fixture","depth","pair","mode","wall_ns","reservation_us",
                     "typed_roots","registered","retained_objects"))
    with binary.open("rb") as handle:
        print(f"binary={hashlib.file_digest(handle,'sha256').hexdigest()} source={pin} fs="
              f"{run(['findmnt','-n','-o','FSTYPE','-T',str(scratch)]).stdout.decode().strip()}",
              file=sys.stderr)
    paths = run(["git", "-C", str(source), "ls-tree", "-r", "--name-only", pin, "src", "tests"]).stdout.decode().splitlines()[:160]
    files = [run(["git","-C",str(source),"show",f"{pin}:{name}"]).stdout for name in paths]
    assert len(files) >= 72
    for family, count in (("overlap", 4), ("spread", 8)):
        with tempfile.TemporaryDirectory(prefix="ravel-frozen-roots-", dir=scratch) as tmp:
            root = Path(tmp)
            pool = root / "shared"
            repos = [root / f"member-{i}" for i in range(count)]
            def cmd(at,*args):
                return [str(binary),"--json","--at",str(at),*args]
            def cli(at,*args):
                return json.loads(run(cmd(at,*args)).stdout)
            def commit(member, label):
                return cli(member, "commit","-m",label,"--author-name","Fixture",
                           "--author-email","fixture@example.test")["commit"]
            cli(root,"pool","init",str(pool))
            for i, member in enumerate(repos):
                member.mkdir()
                cli(member,"init","--pool",str(pool))
                observed = files[:72] if family == "overlap" else files[i::count]
                names = [f"actual-{n:03}.rs" for n in range(len(observed))]
                for name, body in zip(names, observed):
                    (member/name).write_bytes(body)
                opaque = hashlib.shake_256(f"opaque-{0 if family == 'overlap' else i}".encode()).digest(1<<20)
                (member/"opaque").write_bytes(opaque)
                cli(member,"add",*names,"opaque")
                commit(member,f"member {i}")
            project=root/"project"
            project.mkdir()
            cli(project,"project","init","frozen-roots")
            cli(project,"project","component","add","app","--repo",str(repos[0]),"--mount","app")
            cli(project,"project","component","add","lib","--repo",str(repos[-1]),"--mount","lib")
            cli(project,"project","snapshot","create")
            (repos[0]/"project-history.txt").write_bytes(b"second exact pinned generation")
            cli(repos[0],"add","project-history.txt")
            commit(repos[0],"app advances")
            cli(project,"project","snapshot","create","--pin","app=@")
            for i, member in enumerate(repos):
                (member/"stage-only.txt").write_bytes(f"absent from commit {i}".encode())
                cli(member,"add","stage-only.txt")
            for deep in (False, True):
                args=["pool","audit",str(pool)] + (["--deep"] if deep else [])
                expected=cli(root,*args)
                assert expected["audit"]["observed"]==count
                assert expected["advisory"] is True
                for pair in range(pairs):
                    for mode in (("normal","frozen") if pair % 2==0 else ("frozen","normal")):
                        begin=time.perf_counter_ns()
                        observed=cli(root,*args,*(["--freeze-roots"] if mode=="frozen" else []))
                        elapsed=time.perf_counter_ns()-begin
                        receipt=observed["audit"].pop("frozen_root_capture",None)
                        assert observed==expected
                        assert (receipt is not None)==(mode=="frozen")
                        writer.writerow((family,"deep" if deep else "shallow",pair+1,mode,elapsed,
                                         receipt["writer_reservation_us"] if receipt else "",
                                         receipt["typed_roots"] if receipt else "",count,
                                         expected["audit"]["retained_objects_observed"]))
                        sys.stdout.flush()
            # Independent SQLite writer: no data modification while deliberately reserving it.
            connection=sqlite3.connect(repos[-1]/".ravel/state.sqlite",timeout=0)
            try:
                connection.execute("BEGIN IMMEDIATE")
                begin=time.perf_counter_ns()
                failure=run(cmd(root,"pool","audit",str(pool),"--freeze-roots"),check=False)
                elapsed=time.perf_counter_ns()-begin
                assert failure.returncode!=0 and b"refused a busy writer" in failure.stderr, failure
                ordinary=cli(root,"pool","audit",str(pool))
                assert ordinary["audit"]["observed"]==count
                print(f"{family}: independent busy writer refusal {elapsed/1e6:.3f} ms; ordinary observation still succeeds",
                      file=sys.stderr)
            finally:
                connection.rollback()
                connection.close()
            assert cli(root,"pool","audit",str(pool),"--freeze-roots")["audit"]["observed"]==count


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary",type=Path)
    p.add_argument("source",type=Path)
    p.add_argument("pin")
    p.add_argument("scratch",type=Path)
    p.add_argument("--pairs",type=int,default=8)
    a=p.parse_args()
    if a.pairs<4:
        p.error("at least four alternating pairs required")
    try:
        measure(a.binary.resolve(),a.source.resolve(),a.pin,a.scratch.resolve(),a.pairs)
    except subprocess.CalledProcessError as exc:
        sys.stderr.buffer.write(exc.stderr)
        raise


if __name__=="__main__":
    main()
