#!/usr/bin/env python3
"""Compare two local binaries on an exact Ravel Git source snapshot."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
if len(sys.argv) != 4:
    raise SystemExit("usage: scope-tree-holdout.py BASELINE CANDIDATE RAVEL_GIT_CHECKOUT")
baseline, candidate, ravel = [str(pathlib.Path(arg).resolve()) for arg in sys.argv[1:]]
os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
def run(args, cwd=None):
    return subprocess.run(args,cwd=cwd,check=True,capture_output=True).stdout
base = run(["git","-C",ravel,"rev-parse","HEAD"]).decode().strip()
with tempfile.TemporaryDirectory(prefix=".ravel-scope-real-",dir=".") as t:
    git = pathlib.Path(t).resolve() / "git"; git.mkdir()
    native = pathlib.Path(t).resolve() / "native"
    refs = run(["git","-C",ravel,"ls-tree","--name-only",base+":src"]).decode().splitlines()
    paths = ["src/"+p for p in refs if p.endswith(".rs")][:32]
    bundle = subprocess.Popen(["git","-C",ravel,"archive",base,"src"],stdout=subprocess.PIPE)
    subprocess.run(["tar","-xf","-","-C",str(git)],stdin=bundle.stdout,check=True)
    assert bundle.wait() == 0
    run(["git","init","-q","--object-format=sha1","--initial-branch=main"],git)
    run(["git","add","src"],git)
    run(["git","-c","user.name=Fixture","-c","user.email=fixture@example.test","-c","commit.gpgsign=false","commit","-qm","actual Ravel source holdout"],git)
    tip = run(["git","rev-parse","HEAD"],git).decode().strip()
    run([baseline,"git","import",str(git),"--from-commit",tip,"--checkout","--into",str(native)])
    for path in paths:
        with (native / path).open("ab") as out:
            out.write(b"\n// scoped positional test\n")
    args = ["--json","--at",str(native),"status","--tracked-only"]
    for p in reversed(paths):
        args += ["--path",p]
    samples = []
    for i in range(7):
        values = {}
        for exe in ([baseline,candidate] if i%2==0 else [candidate,baseline]):
            before = time.perf_counter_ns(); output=run([exe,*args]); elapsed=(time.perf_counter_ns()-before)/1e6
            values[exe]=(elapsed,output)
        assert values[baseline][1]==values[candidate][1]
        samples.append([values[baseline][0],values[candidate][0]])
    report = json.loads(output)
    assert len(report.get("entries", report.get("paths", []))) == len(paths), report.keys()
    print(json.dumps({"ravel_source_git_id":base,"snapshot_fixture_git_id":tip,
      "selected_paths":len(paths),"matching_status_entries":len(paths),
      "exact_json_every_pair":True,"timing_ms_baseline_candidate":samples},separators=(",",":")))
