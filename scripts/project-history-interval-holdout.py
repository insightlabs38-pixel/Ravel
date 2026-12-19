#!/usr/bin/env python3
"""Matched native Project history intervals over a real selected Git repository."""
import argparse
import csv
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed = (helpers[k] for k in ("argv", "execute", "timed"))
p = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "ripgrep_bare", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
a = p.parse_args()
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", str(a.ripgrep_bare)]
actual = subprocess.check_output([*git, "rev-parse", "compat-holdout"]).decode().strip()
assert actual == pin
ancestor = subprocess.check_output(
    [*git, "rev-parse", "compat-holdout~20"]).decode().strip()
writer=csv.writer(sys.stdout,lineterminator="\n")
writer.writerow(("case","snapshots","after_baseline","pair","order","variant","wall_ns","cpu_s"))
with tempfile.TemporaryDirectory(dir=a.scratch,prefix="ravel-history-interval-") as d:
    top=Path(d)
    source, model = top/"native", top/"project"
    model.mkdir()
    def stock(at,*command):
        return execute(argv(a.baseline,at,*command))
    stock(top,"git","import",str(a.ripgrep_bare),"--branch","compat-holdout","--into",source)
    pins=[stock(source,"git","map",x)["native"] for x in (pin,ancestor)]
    stock(model,"project","init","interval-holdout")
    stock(model,"project","component","add","source","--repo",source,"--mount","source")
    ids=[]
    for i in range(320):
        args=("project","snapshot","create","--pin",f"source=commit:{pins[(i//11)%2]}")
        ids.append(stock(model,*args)["snapshot"]["id"])
    for name,cut,flags in [
        ("four-recent",315,()), ("path-recent",307,("--path","source/Cargo.toml")),
        ("long-in-range",127,("--component","source")), ("entire-range",0,())
    ]:
        cmd=("project","snapshot","history","main","--since",ids[cut],"--limit","2",*flags)
        target=stock(model,*cmd)
        assert target==execute(argv(a.candidate,model,*cmd))
        assert target["history"]["since"]==ids[cut] and target["history"]["target"]==ids[-1]
        for pair in range(10):
            choices=(("stock",a.baseline),("candidate",a.candidate))
            for order,(kind,binary) in enumerate(choices if pair%2==0 else choices[::-1]):
                receipt,duration,cpu,_rss=timed(argv(binary,model,*cmd))
                assert receipt==target
                writer.writerow((name,len(ids),len(ids)-cut-1,pair,order,kind,duration,cpu))
                sys.stdout.flush()
