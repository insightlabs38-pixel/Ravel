"""Verify real Run and Project accounting for one repeated native build asset."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

tool, asset, scratch = [Path(arg).resolve(strict=True) for arg in sys.argv[1:4]]


def cli(at,*args):
    result=subprocess.run([tool,"--json","--at",at,*args],capture_output=True,text=True)
    if result.returncode==0:
        return json.loads(result.stdout)
    import re
    match=re.search(r"Run ([0-9a-f-]+) finished failed",result.stderr)
    if match:
        mode=("--project",) if "--snapshot" in args else ()
        for task in ("left","right","note"):
            detail=subprocess.run([tool,"--json","--at",at,"pipeline","logs",match[1],task,"--stderr",*mode],
                                  capture_output=True,text=True)
            print(task,detail.stdout,detail.stderr,file=sys.stderr)
    raise RuntimeError((args,result.returncode,result.stderr))


def commit(at,*paths):
    cli(at,"add",*paths)
    cli(at,"commit","-m","pinned fixture","--author-name","Fixture","--author-email","fixture@example.test")


size = asset.stat().st_size
assert 9_000_000 < size <= 32 << 20, "use a disposable opaque sample between 9 and 32 MB"
with tempfile.TemporaryDirectory(dir=scratch,prefix="ravel-footprint-real-") as tmp:
    root=Path(tmp)
    app,lib,proj=(root/name for name in ("app","lib","proj"))
    for p in (app,lib,proj):
        p.mkdir()
    cli(app,"init")
    cli(lib,"init")
    shutil.copyfile(asset,app/"opaque")
    (app/"pipeline.toml").write_text("""schema=1
name='observed-runtime-fixture'
[[tasks]]
name='left'
argv=['/bin/sh','-c','source=opaque; test -f "$source" || source=app/opaque; cp "$source" left.zip']
outputs=['left.zip']
[[tasks]]
name='right'
argv=['/bin/sh','-c','source=opaque; test -f "$source" || source=app/opaque; cp "$source" right.zip']
outputs=['right.zip']
[[tasks]]
name='note'
argv=['/bin/sh','-c','printf receipt > note']
outputs=['note']
""")
    commit(app,"opaque","pipeline.toml")
    (lib/"pin").write_bytes(b"independent library")
    commit(lib,"pin")
    cli(proj,"project","init","observed-outputs")
    for name,p in (("app",app),("lib",lib)):
        cli(proj,"project","component","add",name,"--repo",p,"--mount",name)
    snap=cli(proj,"project","snapshot","create")["snapshot"]["id"]
    n=size
    for scope,at,args,mode in (
        ("repository",app,(),()),
        ("project",proj,("--component","app","--snapshot",snap),("--project",))
    ):
        result=cli(at,"pipeline","run","pipeline.toml",*args,"--trusted-host")["run"]
        assert result["state"]=="succeeded"
        ordinary=cli(at,"pipeline","artifacts",result["id"],*mode)
        with_usage=cli(at,"pipeline","artifacts",result["id"],*mode,"--usage")
        obs=with_usage["usage"]
        assert "usage" not in ordinary and ordinary["artifacts"]==with_usage["artifacts"]
        assert obs["artifact_links"]==obs["output_paths"]==3
        assert obs["distinct_payloads"]==obs["observed_files"]==2 and not obs["unavailable_files"]
        assert obs["logical_output_bytes"]==2*n+7 and obs["unique_payload_bytes"]==n+7
        assert n+7<obs["observed_file_bytes"]<n+1024
        print(json.dumps({"scope":scope,"run":result["id"],"snapshot":snap if mode else None,
                          "source_payload_bytes":n,"observation":obs},sort_keys=True))
