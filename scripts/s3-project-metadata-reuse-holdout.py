#!/usr/bin/env python3
"""Compare provider receipts for the same two real-history advances."""
import json, os, shutil, subprocess, sys, tempfile, time, uuid
from pathlib import Path
old, new, engine, search = [Path(a).resolve(strict=True) for a in sys.argv[1:5]]
pins = sys.argv[5:7]
flags=["remote","s3","--endpoint",os.environ["RAVEL_S3_TEST_ENDPOINT"],
       "--bucket",os.environ["RAVEL_S3_TEST_BUCKET"],"--prefix",f"metadata-holdout/{uuid.uuid4()}"]
env={**os.environ,"GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":os.devnull,"LC_ALL":"C"}

def command(seq):
    p=subprocess.run([str(x) for x in seq],capture_output=True,env=env)
    if p.returncode:
        raise RuntimeError(f"{seq} => {p.stderr.decode(errors='replace')}")
    return p.stdout

def git(at,*args):
    return command(["git","-C",at,*args]).decode().strip()

def r(exe,at,*args):
    return json.loads(command([exe,"--json","--at",at,*args]))

with tempfile.TemporaryDirectory(prefix="ravel-metadata-donor-project-") as temp:
    data=Path(temp)
    source=data/"project"; source.mkdir()
    project=r(new,source,"project","init","metadata-donor-real")["project"]["id"]
    bases=[]; tips=[]; native=[]
    for name,git_source,tip in zip(("engine","search"),(engine,search),pins):
        scratch=data/f"{name}.git"; scratch.mkdir()
        git(scratch,"init","--bare","--initial-branch=main",f"--object-format={git(git_source,'rev-parse','--show-object-format')}")
        git(scratch,"fetch","--quiet","--no-tags",str(git_source),f"{tip}:refs/heads/main")
        from_git=git(scratch,"rev-parse",f"{tip}~5")
        local=data/name
        r(new,data,"git","import",scratch,"--branch","main","--into",local)
        first=r(new,local,"git","map",from_git)["native"]
        head=r(new,local,"git","map",tip)["native"]
        r(new,source,"project","component","add",name,"--repo",local,"--mount",name)
        bases.extend(["--pin",f"{name}=commit:{first}"])
        tips.extend(["--pin",f"{name}=commit:{head}"])
        native.append(local); shutil.rmtree(scratch)
    first=r(new,source,"project","snapshot","create",*bases)["snapshot"]["id"]
    r(new,source,*flags,"init")
    r(new,source,*flags,"project-push")
    incoming=r(new,source,"project","snapshot","create","--expect",first,*tips)["snapshot"]["id"]
    results={}
    for label, binary in [("baseline",old),("donors",new)]:
        at=data/f"receiver-{label}"
        if label=="donors":
            # The same source Snapshot must still be the exposed ref at clone.
            # Use a second authorized fixture branch rather than rewinding main.
            r(new,source,"project","snapshot","fork","baseline","--from",first)
            r(new,source,*flags,"project-push","--from","baseline","--branch","baseline")
            branch="baseline"
        else:
            branch="main"
        r(new,source,*flags,"project-clone","--project",project,"--branch",branch,"--expect-snapshot",first,"--into",at)
        if label=="baseline":
            r(new,source,*flags,"project-push","--expect",first)
        begin=time.monotonic()
        opt = ["--reuse-local-metadata"] if label=="donors" else []
        receipt=r(binary,at,*flags,"project-fetch","--into","peer","--expect-snapshot",incoming,*opt)["project_fetch"]
        elapsed=round((time.monotonic()-begin)*1000)
        assert receipt["snapshot"]==incoming
        assert r(new,at,"project","snapshot","show","main")["snapshot"]["id"]==first
        r(new,at,"project","doctor","tracking:peer","--deep")
        results[label]={"fetch_ms_single_run":elapsed,"receipt":receipt}
        if label=="donors":
            retry=r(new,at,*flags,"project-fetch","--into","peer","--expect-snapshot",incoming,
                    "--expect-tracking",incoming,"--reuse-local-metadata")["project_fetch"]
            assert retry["provider"]["metadata_objects"]==retry["provider"]["blob_bytes"]==0
            results["exact_retry"]=retry
        shutil.rmtree(at)  # Owned disposable fixture.
    a,b=[results[k]["receipt"] for k in ("baseline","donors")]
    assert a["copied_objects"]==b["copied_objects"] and a["copied_bytes"]==b["copied_bytes"]
    assert a["provider"]["blob_bytes"]==b["provider"]["blob_bytes"]
    assert b["provider"]["metadata_objects"]+b["provider"]["reused_metadata_objects"]==a["provider"]["metadata_objects"]
    assert b["provider"]["metadata_bytes"]+b["provider"]["reused_metadata_bytes"]==a["provider"]["metadata_bytes"]
    assert b["provider"]["metadata_objects"]<a["provider"]["metadata_objects"]//2
    print(json.dumps(results,sort_keys=True))
