"""Exercise a large selected and full restore across a disposable ZeroS3 restart."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from urllib.parse import urlsplit
import uuid

phase = sys.argv[1]
tool, program, work, asset = [Path(arg).resolve(strict=True) for arg in sys.argv[2:]]
endpoint = os.environ["RAVEL_ZS_FIXTURE_ENDPOINT"]
uri = urlsplit(endpoint)
assert (uri.scheme, uri.hostname, uri.username, uri.password) == ("http", "127.0.0.1", None, None)
assert uri.port
state = work/"proof.json"
app, lib, project = (work/name for name in ("app","lib","project"))
size = (72 << 20) + 17
part = 8 << 20


def sha(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data,"sha256").hexdigest()


def remote(prefix):
    return ("remote","zeros3","--program",program,"--endpoint",endpoint,"--bucket","ravel-fixture","--prefix",prefix)


def cli(at, *args):
    command = [tool,"--json","--at",at,*args]
    p = subprocess.run(command,capture_output=True,text=True)
    assert p.returncode == 0, (args,p.stderr)
    return json.loads(p.stdout)


def commit(repo, name):
    cli(repo,"add",name)
    return cli(repo,"commit","-m","disposable ZeroS3 fixture input","--author-name","Fixture",
               "--author-email","fixture@example.test")["commit"]


if phase=="publish":
    for path in (app,lib,project):
        path.mkdir()
    cli(app,"init")
    cli(lib,"init")
    with asset.open("rb") as data,(app/"payload").open("wb") as out:
        left,index=size,0
        while left:
            n=min(part,left)
            data.seek(index*14311)
            sample=data.read(n)
            assert len(sample)==n
            out.write(sample)
            left-=n
            index+=1
    (lib/"note").write_bytes(b"independent pinned library\n")
    for repo,name in ((app,"payload"),(lib,"note")):
        commit(repo,name)
    cli(project,"project","init","zeros3-segmented")
    for name,path in (("app",app),("lib",lib)):
        cli(project,"project","component","add",name,"--repo",path,"--mount",name)
    snap=cli(project,"project","snapshot","create")["snapshot"]["id"]
    prefix=f"ravel-zero-restart/{uuid.uuid4()}"
    conn=remote(prefix)
    cli(project,*conn,"init")
    pushed=cli(project,*conn,"project-push","--from",snap)["project_transfer"]
    assert pushed["snapshot"]==snap and pushed["object_transfer"]["copied_bytes"]>=size
    state.write_text(json.dumps({"prefix":prefix,"snapshot":snap,"project":pushed["project"],
                                 "payload":sha(app/"payload"),"pushed":pushed},sort_keys=True))
    print(state.read_text())
elif phase=="verify":
    proof=json.loads(state.read_text())
    conn=remote(proof["prefix"])
    snap=proof["snapshot"]
    project_id=proof["project"]
    assert cli(work,*conn,"list","--project",project_id)["branches"]==[{"branch":"main","head":snap}]
    selected=work/"selected"
    r=cli(work,*conn,"project-export-workspace","--project",project_id,"--expect-snapshot",snap,
          "--select","app/payload","--into",selected)
    assert r["workspace_export"]["snapshot"]==snap and r["transferred_object_bytes"]>=size
    assert sha(selected/"app/payload")==proof["payload"] and not (selected/"lib").exists()
    shutil.rmtree(selected)
    restored=work/"restored"
    clone=cli(work,*conn,"project-clone","--project",project_id,"--expect-snapshot",snap,
              "--into",restored)["project_transfer"]
    assert clone["snapshot"]==snap and clone["repositories"]==2
    assert cli(restored,"project","doctor","--deep","--all-refs")["verification"]["snapshots"]==1
    cli(restored,"project","workspace","create","verify","--from","main")
    paths=work/"files"
    cli(restored,"project","workspace","materialize","verify","--into",paths)
    assert sha(paths/"app/payload")==proof["payload"] and (paths/"lib/note").read_bytes()==b"independent pinned library\n"
    shutil.rmtree(paths); shutil.rmtree(restored)
    reconciled=cli(project,*conn,"project-push","--from",snap,"--expect",snap)["project_transfer"]
    assert reconciled["object_transfer"]["copied_bytes"]==0
    print(json.dumps({"status":"qualified-segmented-restart","snapshot":snap,
        "selected_bytes":r["transferred_object_bytes"],"descriptor_bytes":r["transferred_descriptor_bytes"],
        "clone":clone,"reconciled":reconciled,"physical_payload_sha256":proof["payload"]},sort_keys=True))
else:
    raise ValueError(phase)
