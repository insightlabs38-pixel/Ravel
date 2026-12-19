#!/usr/bin/env python3
"""Check bytes and scope of storage observation on a real fresh receiver."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

exe, source, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:]]
pin = "71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"


def call(at, *args):
    p = subprocess.run([exe, "--json", "--at", at, *args], capture_output=True)
    assert p.returncode == 0, (args, p.stderr)
    return json.loads(p.stdout)


def files(root):
    return {
        p.relative_to(root).as_posix(): (p.stat().st_size, hashlib.sha256(p.read_bytes()).hexdigest())
        for p in root.rglob("*") if p.is_file() and not p.is_symlink()
    }


with tempfile.TemporaryDirectory(dir=scratch, prefix="bound-storage-proof-") as tmp:
    box = Path(tmp)
    donor, native, remote, receiver = [box / k for k in ("git", "native", "remote", "receiver")]
    subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-local",
                    "--no-tags", "-b", "develop", source, donor], check=True)
    subprocess.run(["git", "-C", donor, "update-ref", "refs/heads/develop", pin], check=True)
    call(box, "git", "import", donor, "--branch", "develop", "--into", native)
    shutil.rmtree(donor)
    commit = call(native, "show", "@")["id"]
    call(box, "remote", "init", remote)
    call(native, "remote", "push", remote)
    packed = call(box, "remote", "clone", remote, "--packed", "--expect-head", commit, "--into", receiver)
    assert packed["minimum_repository_schema"] == 18
    shutil.rmtree(native)
    shutil.rmtree(remote)
    original = call(receiver, "verify", "--deep")
    pool = receiver / ".ravel/pool"
    before_files = files(pool / "objects")
    physical = pool / "objects/metadata-v1.pack"
    observed = call(receiver, "doctor", "--storage", "--deep")
    assert observed["verification"] == original["verification"] and "storage" not in original
    storage = observed["storage"]
    assert storage["loose"]["ordinary_files"] == 0 and storage["loose"]["file_bytes"] == 0
    assert storage["blob_packs"]["distinct_blobs"] == 2407
    assert storage["grouped_metadata"]["records"] == packed["metadata_pack"]["records"] == 2400
    assert storage["grouped_metadata"]["file_bytes"] == physical.stat().st_size == packed["metadata_pack"]["bytes"]
    assert storage["grouped_metadata"]["allocated_bytes"] == physical.stat().st_blocks * 512
    assert call(receiver, "doctor", "--storage", "--deep") == observed
    assert files(pool / "objects") == before_files
    assert call(receiver, "show", "@")["id"] == commit
    (receiver / "proof-later.txt").write_bytes(b"native ordinary loose successor\n")
    call(receiver, "add", "proof-later.txt")
    next_tip = call(receiver, "commit", "-m", "native fixture", "--author-name", "Fixture",
                    "--author-email", "fixture@example.test")["commit"]
    later = call(receiver, "doctor", "--storage", "--deep")
    assert later["verification"]["objects"]["commits"] == 356
    assert later["storage"]["loose"]["ordinary_files"] == 3
    assert later["storage"]["grouped_metadata"] == storage["grouped_metadata"]
    assert later["storage"]["blob_packs"] == storage["blob_packs"]
    expected = sum(v[0] for k,v in files(pool / "objects").items() if k != "metadata-v1.pack")
    assert later["storage"]["loose"]["file_bytes"] == expected
    assert call(receiver, "show", "@")["id"] == next_tip
    print(json.dumps({"native_git_pin": pin, "original_commit": commit, "successor": next_tip,
                      "observed_before": storage, "observed_after": later["storage"],
                      "verified_before": original["verification"]["objects"],
                      "verified_after": later["verification"]["objects"],
                      "unchanged_read_only_observation": True}, sort_keys=True))
