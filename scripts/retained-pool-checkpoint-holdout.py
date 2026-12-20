#!/usr/bin/env python3
"""Retained-only shared pool recovery on two real native histories."""
import hashlib, json, os, shutil, subprocess, sys, tempfile, time
from pathlib import Path
binary, engine, search = [Path(a).resolve(strict=True) for a in sys.argv[1:4]]
pins = sys.argv[4:6]
compact = "--packed-live" in sys.argv[6:]
preflight = "--check-recovery" in sys.argv[6:]
checkpoint_flags = [flag for flag in sys.argv[6:] if flag not in ("--packed-live", "--check-recovery")]
legacy = os.environ.get("RAVEL_LEGACY_BINARY")
if legacy:
    legacy = Path(legacy).resolve(strict=True)
owner_env = {**os.environ, "GIT_CONFIG_NOSYSTEM":"1", "GIT_CONFIG_GLOBAL":os.devnull, "LC_ALL":"C"}

def call(args, success=True):
    p=subprocess.run([str(x) for x in args],capture_output=True,env=owner_env)
    if (p.returncode==0)!=success:
        raise RuntimeError(f"{args} => {p.stderr.decode(errors='replace')}")
    return p.stdout if success else p.stderr

def git(at,*args):
    return call(["git","-C",at,*args]).decode().strip()

def ravel(at,*args,success=True):
    response=call([binary,"--json","--at",at,*args],success=success)
    return json.loads(response) if success else response.decode()

def bytes_on_disk(root):
    return sum(x.stat().st_blocks*512 for x in root.rglob("*") if x.is_file())

with tempfile.TemporaryDirectory(prefix="ravel-retained-real-") as tmp:
    root=Path(tmp)
    live, image, recovered, offline=[root/x for x in ("pool","image","recovered","old-generation")]
    owner=ravel(root,"pool","init",live)["pool"]["id"]
    if legacy:
        call([legacy,"--json","--at",root,"pool","status",live])
    proof={}
    members=[]
    for name, source, tip in zip(("engine","search"),(engine,search),pins):
        selected=root/f"{name}.git"; selected.mkdir()
        git(selected,"init","--bare","--initial-branch=main",f"--object-format={git(source,'rev-parse','--show-object-format')}")
        git(selected,"fetch","--quiet","--no-tags",str(source),f"{tip}:refs/heads/main")
        original=root/f"{name}-source"; bank=root/f"{name}-bank"
        repo=root/name; repo.mkdir(); members.append(repo)
        imported=ravel(root,"git","import",selected,"--branch","main","--preserve-signed","--into",original)["import"]
        pin=ravel(original,"git","map",tip)["native"]
        ravel(original,"remote","init",bank)
        ravel(original,"remote","push",bank)
        ravel(repo,"init","--pool",live)
        ravel(repo,"remote","fetch",bank,"--into","retained","--expect-head",pin)
        assert ravel(repo,"show","branch:retained")["id"]==pin
        proof[name]={"git":tip,"commits":int(git(selected,"rev-list","--count",tip)),"native":pin,"objects":imported["mapped_objects"]}
        for tree in (original,bank,selected):
            shutil.rmtree(tree)  # Newly created temporary sources only.
    (members[0]/"orphan").write_bytes(hashlib.shake_256(b"disposable orphan control").digest(8<<20))
    ravel(members[0],"add","orphan"); ravel(members[0],"unstage","orphan")
    (members[1]/"staged").write_bytes(b"must survive checkpoint and recovery\n")
    ravel(members[1],"add","staged")
    audit=ravel(root,"pool","audit",live,"--deep","--freeze-roots")["audit"]
    expected=audit["frozen_root_capture"]["root_set"]
    old_physical=bytes_on_disk(live)
    begin=time.monotonic()
    checkpoint=ravel(root,"pool","checkpoint",live,"--expect-root-set",expected,"--into",image,*checkpoint_flags)["checkpoint"]
    checkpoint_ms=round((time.monotonic()-begin)*1000)
    assert checkpoint["repositories"]==2 and checkpoint["objects"]==audit["retained_objects_observed"]
    assert checkpoint["checkpoint"]==ravel(root,"pool","verify-checkpoint",image)["checkpoint"]["checkpoint"]
    assert audit["objects_unseen_in_observed_roots"]>=1
    preflight_proof = {}
    if preflight:
        check_args = ("pool","check-recovery",live,image,"--expect-checkpoint",checkpoint["checkpoint"])
        initial = ravel(root,*check_args)["recovery_check"]
        assert initial["exact_root_set"] and initial["observed_root_set"] == expected
        (members[1]/"staged").write_bytes(b"uncovered payload at the same root count\n")
        ravel(members[1],"add","staged")
        assert "misses 1 current typed roots" in ravel(root,*check_args,success=False)
        ravel(members[1],"unstage","staged")
        reduced = ravel(root,*check_args)["recovery_check"]
        assert not reduced["exact_root_set"] and reduced["observed_typed_roots"] == initial["observed_typed_roots"]-1
        (members[1]/"staged").write_bytes(b"must survive checkpoint and recovery\n")
        ravel(members[1],"add","staged")
        assert ravel(root,*check_args)["recovery_check"] == initial
        preflight_proof = {"exact_before_and_after":True,"uncovered_same_count_refused":True,
                           "covered_subset_admitted":True,"original_path_still_usable":live.is_dir()}
    (members[1]/"newer").write_bytes(b"younger than the captured root set\n")
    ravel(members[1],"add","newer")
    live.rename(offline)
    begin=time.monotonic()
    result = ravel(root,"pool","recover-checkpoint",image,"--expect-checkpoint",checkpoint["checkpoint"],
                   "--into",recovered,*(["--packed-live"] if compact else []))["checkpoint"]
    assert result.get("installed_pool_format") == (2 if compact else None)
    recovered_bytes = bytes_on_disk(recovered)
    recover_ms=round((time.monotonic()-begin)*1000)
    binding=members[1]/".ravel"/"POOL_BINDING"
    before_binding=binding.read_bytes()
    blocked=ravel(members[1],"pool","rebind",recovered,"--expect",owner,success=False)
    assert "Blob" in blocked and "No such file" in blocked,blocked
    assert binding.read_bytes()==before_binding
    assert not live.exists() and offline.is_dir()
    offline.rename(live)
    ravel(members[1],"unstage","newer")
    live.rename(offline)
    start_rebind = time.monotonic()
    for repo in members:
        ravel(repo,"pool","rebind",recovered,"--expect",owner)
        assert ravel(repo,"show","branch:retained")["id"]==proof[repo.name]["native"]
        result=ravel(repo,"verify","--deep")["verification"]
        assert result["staged"]==(repo==members[1])
    rebind_ms = round((time.monotonic()-start_rebind)*1000)
    live_audit = ravel(root,"pool","audit",recovered,"--deep","--freeze-roots")["audit"]
    if compact:
        assert live_audit["packed"]["distinct_retained_objects_observed"] == checkpoint["objects"]
        assert live_audit["packed"]["retained_packed_only_observed"] > 0
        assert live_audit["grouped_metadata"]["retained_grouped_only_observed"] > 0
        assert live_audit["objects_unseen_in_observed_roots"] is None and live_audit["unexpected_entries"] == 0
    receipt = None
    if legacy:
        old_check = [legacy,"--json","--at",members[0],"verify","--deep"]
        if compact:
            err = call(old_check, success=False).decode()
            assert "not a ready Ravel shared pool" in err, err
        else:
            call(old_check)
        receipt = "refused at pool boundary" if compact else "opened ordinary pool"
    # A brand-new loose revision can refer into the immutable base.
    ravel(members[1],"unstage","staged")
    for repo in members:
        if repo.name == "engine":
            ravel(repo,"switch","retained")
        # The ripgrep tip includes objects unsupported by worktree switch;
        # keep its exact retained history and use its independent empty main.
        (repo/"after-recovery").write_text("new data beside the retained base\n")
        ravel(repo,"add","after-recovery")
        ravel(repo,"commit","-m","live recovery fixture","--author-name","Fixture","--author-email","fixture@example.test")
        ravel(repo,"verify","--deep")
    print(json.dumps({"sources":proof,"checkpoint":checkpoint,"unseen_objects_while_frozen":audit["objects_unseen_in_observed_roots"],
                      "source_allocated_before_newer_edit":old_physical,"separate_image_allocated":bytes_on_disk(image),
                      "recovered_pool_allocated":recovered_bytes,"recovery_layout":"compact" if compact else "ordinary",
                      "old_reader":receipt,"combined_rebind_and_verify_ms":rebind_ms, "new_commits_verified":2,
                      "newer_root_refused_rebind":True,"commits_parented_by_packed_base":1 if compact else 0,
                      "original_generation_kept":offline.is_dir(), "checkpoint_ms":checkpoint_ms,"recover_ms":recover_ms,
                      **({"preflight":preflight_proof} if preflight else {}),
                      "filesystem":call(["findmnt","-n","-o","FSTYPE","-T",root]).decode().splitlines()[-1]},sort_keys=True))
