#!/usr/bin/env python3
"""Preview two verified static artifacts with shared actual body bytes."""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

binary, asset = [Path(a).resolve(strict=True) for a in sys.argv[1:3]]
size = asset.stat().st_size
assert (8 << 20) < size < (70 << 20)
with asset.open("rb") as stream:
    want = hashlib.file_digest(stream, "sha256").hexdigest()
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

with tempfile.TemporaryDirectory(prefix="ravel-composed-static-") as temp:
    root = Path(temp)
    base = [binary, "--json", "--at", root]
    def ravel(*args, okay=True):
        out = subprocess.run([*base,*args],capture_output=True,timeout=20)
        assert (out.returncode==0)==okay, (args, out.stderr.decode())
        return json.loads(out.stdout) if okay else None

    ravel("init")
    shutil.copyfile(asset, root/"payload")
    (root/"pipeline.toml").write_text("""schema=1
name='two-immutable-artifacts'
[[tasks]]
name='app'
argv=['/bin/sh','-c','cp payload one.bin; cp payload two.bin; printf application > index.html']
outputs=['one.bin','two.bin','index.html']
[[tasks]]
name='docs'
argv=['/bin/sh','-c','cp payload one.bin; cp payload two.bin; printf reference > index.html']
outputs=['one.bin','two.bin','index.html']
""")
    ravel("add","pipeline.toml","payload")
    ravel("commit","-m","compose-preview holdout","--author-name","Fixture","--author-email","fixture@example.test")
    run=ravel("pipeline","run","pipeline.toml","--trusted-host")["run"]["id"]
    artifacts=[x["artifact"]["id"] for x in ravel("pipeline","artifacts",run)["artifacts"]]
    assert len(artifacts)==2 and artifacts[0]!=artifacts[1]
    routes=["--mount",f"app={artifacts[0]}","--mount",f"docs={artifacts[1]}"]
    logical=4*size+len(b'application')+len(b'reference')
    assert logical > 32<<20
    ravel("pipeline","preview-composed",*routes,"--spool-budget",str(logical-1),"--requests","1",okay=False)
    worker=subprocess.Popen([*base,"pipeline","preview-composed",*routes,
                              "--spool-budget",str(logical),"--requests","4"],
                             stdout=subprocess.PIPE,text=True)
    try:
        assert worker.stdout is not None
        ready=json.loads(worker.stdout.readline())
        assert ready["routes"]==2 and ready["spooled"]
        url=ready["url"]
        actual=set()
        for mount in ("app","docs"):
            with opener.open(url+"/"+mount+"/",timeout=10) as response:
                actual.add(response.read())
        assert actual=={b'application',b'reference'}
        with opener.open(urllib.request.Request(url+"/docs/two.bin",method="HEAD"),timeout=10) as response:
            assert response.headers["Content-Length"]==str(size) and not response.read()
        with opener.open(url+"/app/one.bin",timeout=10) as response:
            assert response.headers["Content-Length"]==str(size)
            assert hashlib.file_digest(response,"sha256").hexdigest()==want
        assert worker.wait(timeout=5)==0
    finally:
        if worker.poll() is None:
            worker.kill()
            worker.wait()
    print(json.dumps({"logical_bytes":logical,"distinct_payload_bytes":size+len(b"application")+len(b"reference"),
                      "asset_bytes":size,"asset_sha256":want,"routes":2,
                      "verified_distinct_index_pages":True,"under_budget_refused":True,
                      "exact_head_and_get":True},sort_keys=True))
