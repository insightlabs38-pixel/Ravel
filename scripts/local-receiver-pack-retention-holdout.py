#!/usr/bin/env python3
"""Pair live filesystem pushes with and without a pre-verified receiver body."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("before", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("qoi_git", type=Path)
p.add_argument("qoi_commit")
p.add_argument("ravel_package", type=Path)
a = p.parse_args()
before, candidate, qoi_git, release = (
    file.resolve(strict=True) for file in (a.before, a.candidate, a.qoi_git, a.ravel_package)
)
assert sha256(before.read_bytes()).digest() != sha256(candidate.read_bytes()).digest()


def r(exe, at, *args, reject=False):
    reply = subprocess.run([exe, "--at", at, "--json", *args], capture_output=True, timeout=300)
    if reject:
        assert reply.returncode != 0, args
        return
    if reply.returncode:
        raise RuntimeError(f"{args}: {reply.stderr.decode(errors='replace')}")
    return json.loads(reply.stdout)


def commit(owner, file, label):
    r(candidate, owner, "add", file)
    return r(candidate, owner, "commit", "-m", label, "--author-name", "Fixture",
             "--author-email", "fixture@example.test")["commit"]


def allocation(path):
    return int(subprocess.check_output(["du", "-sB1", str(path)], text=True).split()[0])


with tempfile.TemporaryDirectory(prefix="ravel-receiver-pack-retention-") as folder:
    root = Path(folder)
    owner, writer = root / "qoi", root / "pack-source"
    r(candidate, root, "git", "import", qoi_git, "--from-commit", a.qoi_commit,
      "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
    base = r(candidate, owner, "show", "@")["id"]
    writer.mkdir()
    r(candidate, writer, "init")
    name = "ravel-linux-package.tar.gz"
    digest = sha256(release.read_bytes()).hexdigest()
    for path in (writer, owner):
        shutil.copyfile(release, path / name)
    commit(writer, name, "Exact package bank")
    tip = commit(owner, name, "Record released Ravel binary as a native Blob")
    (owner / "receiver-miss.txt").write_bytes(b"unrelated receiver catalog case\n" * (1 << 15))
    miss = commit(owner, "receiver-miss.txt", "No matching packed receiver body")
    prepared = root / "package.pack"
    r(candidate, writer, "pack", "from-revision", "--compact", "--into", prepared)
    writer.rename(root / "pack-source-offline")
    rows = {}
    for cohort in ("preverified", "miss"):
        order = ("before", "candidate", "candidate", "before")
        expected_pin = tip if cohort == "preverified" else miss
        expected_base = base if cohort == "preverified" else tip
        common = None
        rows[cohort] = []
        for index, arm in enumerate(order):
            runner = before if arm == "before" else candidate
            remote = root / f"{cohort}-{index}"
            r(candidate, root, "remote", "init", remote, "--seed", owner,
              "--seed-commit", expected_base)
            if cohort == "preverified":
                r(candidate, remote / "data", "pack", "attach", prepared)
            physical = remote / "data/.ravel/pool"
            initial = allocation(physical)
            start = time.monotonic_ns()
            receipt = r(runner, owner, "remote", "push", remote, "--from", expected_pin,
                        "--expect", expected_base)["transfer"]
            elapsed = (time.monotonic_ns() - start) // 1_000_000
            end = allocation(physical)
            check = r(candidate, remote / "data", "verify", "--deep")["verification"]
            assert check["deep"] and receipt["commit"] == expected_pin and receipt["base"] == expected_base
            if common is None:
                common = receipt, check
            assert common == (receipt, check)
            recovered = root / f"offline-{cohort}-{index}"
            r(candidate, root, "remote", "export-paths", remote, "--expect-head", expected_pin,
              "--select", name, "--into", recovered)
            assert sha256((recovered / name).read_bytes()).hexdigest() == digest
            shutil.rmtree(remote)
            shutil.rmtree(recovered)
            rows[cohort].append({"arm": arm, "ms": elapsed, "added_allocated_pool_bytes": end - initial,
                                 "logical_transfer_bytes": receipt["payload_bytes"],
                                 "exact_objects": receipt["objects"], "decoded_package_sha256": digest})
    print(json.dumps({
        "source_git": a.qoi_commit, "native_base": base, "native_package_commit": tip,
        "native_miss_commit": miss, "package_sha256": digest, "package_bytes": release.stat().st_size,
        "paired": rows, "exact_receipts_match": True, "deep_receiver_verified": True,
    }, sort_keys=True))
