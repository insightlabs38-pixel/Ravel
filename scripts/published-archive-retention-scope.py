#!/usr/bin/env python3
"""Measure which retained fixture roots a published archive actually preserves."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
for item in ("ravel", "ravel_git", "scratch"):
    parser.add_argument(item, type=lambda x: Path(x).resolve(strict=True))
parser.add_argument("--check-root-receipt",action="store_true")
args = parser.parse_args()
pin = "b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428"

def cli(root,*argv):
    child = subprocess.run([args.ravel,"--json","--at",root,*map(str,argv)],capture_output=True)
    assert child.returncode==0,(argv,child.stderr.decode())
    return json.loads(child.stdout)

def stat(path):
    info=path.stat()
    return {"bytes": info.st_size, "allocated_bytes": info.st_blocks*512}

def commit(repo, title):
    return cli(repo,"commit","-m",title,"--author-name","Fixture","--author-email","fixture@example.invalid")["commit"]

def receipt(root):
    return {p.relative_to(root).as_posix():hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob("*") if p.is_file() and ".ravel" not in p.relative_to(root).parts}

def sha(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file,"sha256").hexdigest()

names=subprocess.check_output(["git","-C",args.ravel_git,"ls-tree","-r","--name-only",pin,"src","tests"]).decode().splitlines()
corpus={f"sample-{i:03}.rs":subprocess.check_output(["git","-C",args.ravel_git,"show",f"{pin}:{n}"])
        for i,n in enumerate(names[:96])}
assert len(corpus)==96
for overlap in (True,False):
    with tempfile.TemporaryDirectory(prefix="ravel-pool-archive-scope-",dir=args.scratch) as loc:
        root=Path(loc)
        owners=root/"owners"
        owners.mkdir()
        pool,project=owners/"pool",owners/"project"
        project.mkdir()
        cli(owners,"pool","init",pool)
        cli(project,"project","init","retained-archive-scope")
        expected={}
        repos={}
        rows=list(corpus.items())
        for i,name in enumerate(("app","dependency")):
            repo=owners/name
            repo.mkdir()
            repos[name]=repo
            cli(repo,"init","--pool",pool)
            selected=rows[:48] if overlap else rows[i*48:(i+1)*48]
            for path,data in selected:
                (repo/path).write_bytes(data)
            (repo/"opaque").write_bytes(hashlib.shake_256(name.encode()).digest(1<<20))
            cli(repo,"add","--recursive",".")
            commit(repo,"published "+name)
            cli(project,"project","component","add",name,"--repo",repo,"--mount",name)
            expected.update({name+"/"+path:digest for path,digest in receipt(repo).items()
                             if not path.startswith(".ravel/")})
        published=cli(project,"project","snapshot","create")["snapshot"]["id"]
        flags=("pool","audit",pool,"--deep","--freeze-roots")
        clean=cli(owners,*flags)["audit"]
        original_archive=root/"before-staging-project.ravel"
        cli(project,"project","bundle",published,"--compact","--into",original_archive)
        original_repo={}
        for name,repo in repos.items():
            archive=root/("before-staging-"+name+".ravel")
            cli(repo,"bundle","write-refs","--compact","--into",archive)
            original_repo[name]=sha(archive)
        for name,repo in repos.items():
            (repo/"staged-only").write_bytes(("not in a published Snapshot: "+name).encode())
            cli(repo,"add","staged-only")
        staged=cli(owners,*flags)["audit"]
        assert clean["observed"]==staged["observed"]==2
        assert staged["retained_objects_observed"]==clean["retained_objects_observed"]+2
        assert staged["frozen_root_capture"]["typed_roots"]==clean["frozen_root_capture"]["typed_roots"]+2
        own={}
        for name,repo in repos.items():
            archive=root/(name+".ravel")
            now=time.perf_counter_ns()
            cli(repo,"bundle","write-refs","--compact","--into",archive)
            own[name]={**stat(archive),"write_ns":time.perf_counter_ns()-now,"sha256":sha(archive)}
            assert original_repo[name]==own[name]["sha256"], ("staging changed portable repo archive",name)
        bundle=root/"published-project.ravel"
        now=time.perf_counter_ns()
        evidence=cli(project,"project","bundle",published,"--compact","--into",bundle)
        combined={**stat(bundle),"write_ns":time.perf_counter_ns()-now,"sha256":sha(bundle)}
        assert sha(original_archive)==combined["sha256"], "staging changed portable Project archive"
        root_receipt=None
        if args.check_root_receipt:
            initial=clean["frozen_root_capture"]["root_set"]
            changed=staged["frozen_root_capture"]["root_set"]
            assert initial!=changed
            latest=cli(owners,*flags,"--expect-root-set",changed)["audit"]
            assert latest["frozen_root_capture"]["root_set"]==changed
            stale=subprocess.run([args.ravel,"--json","--at",owners,*map(str,flags),
                                  "--expect-root-set",initial],capture_output=True)
            assert stale.returncode!=0 and not stale.stdout and b"root set changed" in stale.stderr
            for repo in repos.values():
                cli(repo,"unstage","staged-only")
            regular=cli(owners,*flags,"--expect-root-set",initial,"--top-unseen",4)["audit"]
            assert regular["frozen_root_capture"]["root_set"]==initial
            assert regular["physical_objects"]==staged["physical_objects"]
            assert regular["physical_objects"]>clean["physical_objects"]
            root_receipt={"before_stage":initial,"while_staged":changed,"after_unstage":initial,
                          "stale_receipt_refused":True,"physical_objects_after_unstage":regular["physical_objects"],
                          "physical_objects_before_stage":clean["physical_objects"]}
        owners.rename(root/"owners-offline")
        into=root/"restored"
        cli(root,"project","restore",bundle,"--into",into)
        checked=cli(into,"project","doctor",published,"--deep")["verification"]
        cli(into,"project","workspace","create","restored","--from",published)
        files=root/"materialized"
        cli(into,"project","workspace","materialize","restored","--into",files)
        assert receipt(files)==expected
        assert not list(files.rglob("staged-only"))
        assert not owners.exists()
        print(json.dumps({"fixture":"overlap" if overlap else "disjoint", "pin":pin,
            "exact_published_snapshot":published,"available_owners_before_archive":2,
            "observed_loose_allocated_before_stage":clean["allocated_object_bytes"],
            "typed_roots_before_stage":clean["frozen_root_capture"]["typed_roots"],
            "typed_roots_with_stage":staged["frozen_root_capture"]["typed_roots"],
            "observed_retained_before_stage":clean["retained_objects_observed"],
            "observed_retained_with_stage":staged["retained_objects_observed"],"repo_only_archives":own,
            "project_archive":combined,"archived_project_receipt":evidence,
            "verified_project_repositories":checked["repositories"],"matched_materialized_files":len(expected),
            "stage_not_archived":True,"original_owners_offline":True,"destructive_operations":False,
            "optional_root_receipt":root_receipt},
            sort_keys=True),flush=True)
