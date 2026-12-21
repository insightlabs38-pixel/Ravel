#!/usr/bin/env python3
"""Run interleaved exact deep checks on two real imported histories.

Arguments: serial Ravel, bounded Ravel, pinned Ravel Git source,
and pinned ripgrep Git source. The fixture source IDs are recorded below.
Use independently built executables with identical configurations.
"""
from pathlib import Path
import hashlib,json,statistics,subprocess,sys,tempfile,time

old,new,ravel,rg=(Path(p).resolve(strict=True) for p in sys.argv[1:])
arms={"serial":old,"bounded":new}
def cli(binary,at,*args):
 p=subprocess.run([binary,"--json","--at",at,*args],capture_output=True,check=True,timeout=240)
 return json.loads(p.stdout)
result={"builds":{name:hashlib.file_digest(exe.open("rb"),"sha256").hexdigest() for name,exe in arms.items()},"pair_groups":[]}
with tempfile.TemporaryDirectory(prefix="ravel-verify-real-") as tmp:
 for name,source,tip in (
   ("ravel-sha256-packed",ravel,"cf919224d683d58fd58673ac713cababc886e4d04d331a415bad2200b4d423e3"),
   ("ripgrep-sha1-loose",rg,"3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f"),
 ):
  at=Path(tmp)
  into=at/name
  layout=["--compact-blobs","--group-metadata"] if name.endswith("packed") else []
  cli(old,at,"git","import",source,"--into",into,"--from-commit",tip,"--preserve-signed",*layout)
  cold=cli(old,into,"verify","--revision","main","--deep")
  assert cold["revision_verification"]["deep"]
  # Prime the same retained graph before interleaving independent CLI processes.
  assert cli(new,into,"verify","--revision","main","--deep")==cold
  rows={k:[] for k in arms}
  for round in range(3):
   order=("serial","bounded") if round%2==0 else ("bounded","serial")
   for arm in order:
    t=time.perf_counter()
    result_for_arm=cli(arms[arm],into,"verify","--revision","main","--deep")
    rows[arm].append(float(f"{(time.perf_counter()-t)*1000:.3f}"))
    assert result_for_arm==cold
  result["pair_groups"].append({"workload":name,"git_tip":tip,"receipt":cold,"wall_millis":rows,"median_speedup":statistics.median(rows["serial"])/statistics.median(rows["bounded"])})
print(json.dumps(result,sort_keys=True))
