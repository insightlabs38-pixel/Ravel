"""Exercise a large selected and full restore across a disposable ZeroS3 restart."""
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import time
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
elif phase=="cut":
    proof=json.loads(state.read_text())
    conn=remote(proof["prefix"])
    into=work/"interrupted"
    stage=work/"held-parts"
    args=("project-clone","--project",proof["project"],"--expect-snapshot",proof["snapshot"],
          "--resume-dir",stage,"--into",into)
    child=subprocess.Popen([tool,"--json","--at",work,*conn,*args],
                           stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    deadline=time.monotonic()+15
    try:
        while child.poll() is None and time.monotonic()<deadline:
            if any(re.fullmatch(r"part-[a-f0-9]{64}",path.name) for path in stage.glob("part-*")):
                break
            time.sleep(.002)
        else:
            raise AssertionError("interrupted clone did not expose a verified private part")
        child.kill()
        child.communicate(timeout=5)
    finally:
        if child.poll() is None:
            child.kill()
            child.communicate(timeout=5)
    sizes=[path.stat().st_size for path in stage.glob("part-*") if re.fullmatch(r"part-[a-f0-9]{64}",path.name)]
    assert child.returncode<0 and not into.exists()
    assert 1<=len(sizes)<10 and 0<sum(sizes)<size, sizes
    proof["cut_kept_verified_records"]=len(sizes)
    proof["cut_kept_verified_bytes"]=sum(sizes)
    state.write_text(json.dumps(proof,sort_keys=True))
    print(json.dumps({"before_provider_restart":proof["cut_kept_verified_bytes"],
                      "parts":proof["cut_kept_verified_records"],"destination_visible":False}))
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
    held=proof.get("cut_kept_verified_bytes")
    options=("--resume-dir",work/"held-parts") if held is not None else ()
    # Only the remote and retained private parts are available while cloning.
    for donor in (app,lib):
        donor.rename(work/("offline-"+donor.name))
    try:
        transfer=cli(work,*conn,"project-clone","--project",project_id,"--expect-snapshot",snap,
                     *options,"--into",restored)
        clone=transfer["project_transfer"]
        resume=transfer.get("resume_parts")
        if held is not None:
            assert resume["reused_bytes"]==held and resume["fetched_bytes"]==size-held, resume
            assert resume["reused_parts"]==proof["cut_kept_verified_records"], resume
            assert resume["reused_parts"]+resume["fetched_parts"]==10, resume
        assert clone["snapshot"]==snap and clone["repositories"]==2
        assert cli(restored,"project","doctor","--deep","--all-refs")["verification"]["snapshots"]==1
        cli(restored,"project","workspace","create","verify","--from","main")
        paths=work/"files"
        cli(restored,"project","workspace","materialize","verify","--into",paths)
        assert sha(paths/"app/payload")==proof["payload"] and (paths/"lib/note").read_bytes()==b"independent pinned library\n"
        shutil.rmtree(paths); shutil.rmtree(restored)
    finally:
        for donor in (app,lib):
            (work/("offline-"+donor.name)).rename(donor)
    reconciled=cli(project,*conn,"project-push","--from",snap,"--expect",snap)["project_transfer"]
    assert reconciled["object_transfer"]["copied_bytes"]==0
    print(json.dumps({"status":"qualified-segmented-restart","snapshot":snap,
        "selected_bytes":r["transferred_object_bytes"],"descriptor_bytes":r["transferred_descriptor_bytes"],
        "clone":clone,"reconciled":reconciled,"physical_payload_sha256":proof["payload"],
        **({"resume_after_interruption":resume} if held is not None else {})},sort_keys=True))
else:
    raise ValueError(phase)
