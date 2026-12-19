#!/usr/bin/env python3
"""Measure exact literal tracked scans as a subset of full verified status."""
import argparse
import csv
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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--git-source", type=Path, required=True)
    p.add_argument("--revision", required=True)
    p.add_argument("--rounds", type=int, default=8)
    args = p.parse_args()
    out = csv.writer(sys.stdout)
    out.writerow(("family","round","mode","milliseconds","selected_rows"))
    binary = args.binary.resolve()
    with tempfile.TemporaryDirectory(prefix="ravel-scoped-status-",dir=args.scratch) as tmp:
        root = Path(tmp)
        for family, scope in (("source","src/status.rs"),("wide","group-00"),("large","group-00")):
            src, into = root / family / "source", root / family / "native"
            src.mkdir(parents=True)
            files=generate(src,family,args.git_source,args.revision)
            run(binary,"git","import",src,"--into",into)
            expected_edits=0
            for original in files:
                relative=original.relative_to(src)
                copy=into/relative
                copy.parent.mkdir(parents=True,exist_ok=True)
                shutil.copy2(original,copy)
                if str(relative)==scope or str(relative).startswith(scope+"/"):
                    with copy.open("r+b") as handle:
                        value=handle.read(1)
                        if value:
                            handle.seek(0)
                            handle.write(bytes([value[0]^0x20]))
                            expected_edits+=1
            if not expected_edits:
                raise RuntimeError(f"{family}: fixture did not modify any selected paths")
            # Exercise the indexed staging range as well for the wide checkout.
            if family == "wide":
                run(binary, "--at", into, "add", *(f.relative_to(src) for f in files))
            commands={}
            base=[binary,"--json","--at",into,"status","--tracked-only"]
            commands["full"]=base
            commands["selected"]=base+["--path",scope]
            for n in range(args.rounds):
                pair={}
                for mode in ("full","selected")[::1 if n%2==0 else -1]:
                    started=time.perf_counter_ns()
                    raw=run(*commands[mode])
                    elapsed=(time.perf_counter_ns()-started)/1e6
                    pair[mode]=json.loads(raw)["paths"]
                    out.writerow((family,n+1,mode,f"{elapsed:.3f}",len(pair[mode])))
                expected=[row for row in pair["full"]
                          if row["path"]==scope or row["path"].startswith(scope+"/")]
                if len(expected)!=expected_edits or expected!=pair["selected"]:
                    raise RuntimeError(f"{family}: scope differs from full exact observations")
                sys.stdout.flush()


if __name__ == "__main__":
    main()
