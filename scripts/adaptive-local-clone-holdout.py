#!/usr/bin/env python3
"""Pair automatic and compatibility filesystem clones of pinned real histories."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
from random import Random
import shutil
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
p.add_argument("--controls-only", action="store_true")
a = p.parse_args()
binary = a.ravel.resolve(strict=True)


def r(at, *words, reject=False):
    result = subprocess.run([binary, "--json", "--at", at, *words],
                            capture_output=True, timeout=600)
    if reject:
        assert result.returncode != 0
        return
    if result.returncode:
        raise RuntimeError(f"{words!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def worktree_identity(root):
    digest = sha256()
    for parent, dirs, files in os.walk(root):
        dirs[:] = sorted(name for name in dirs if name != ".ravel")
        for name in sorted(files):
            file = Path(parent) / name
            assert file.is_file() and not file.is_symlink()
            entry = (file.relative_to(root).as_posix(), file.stat().st_mode & 0o111,
                     sha256(file.read_bytes()).hexdigest())
            digest.update(json.dumps(entry).encode() + b"\n")
    return digest.hexdigest()


def seed(root, source, pin):
    remote = root / "remote"
    r(root, "remote", "init", remote, "--seed", source, "--seed-commit", pin)
    source.rename(root / "owner-offline")
    return remote


def observe(root, remote, pin, arm, run):
    out = root / f"clone-{run}"
    start = time.monotonic_ns()
    opts = ("--loose",) if arm == "loose" else ()
    receipt = r(root, "remote", "clone", remote, "--expect-head", pin, "--into", out, *opts)
    elapsed = time.monotonic_ns() - start
    proof = r(out, "verify", "--deep")["verification"]
    assert proof["deep"] and receipt["transfer"]["commit"] == pin
    footprint = int(subprocess.check_output(
        ["du", "-sB1", str(out / ".ravel/pool")], text=True).split()[0])
    inventory = (receipt["transfer"], proof, worktree_identity(out))
    # Retain receipts instead of accumulating equivalent packed and loose copies.
    shutil.rmtree(out)
    return inventory, {"arm": arm, "milliseconds": elapsed // 1_000_000,
                       "allocated_pool_bytes": footprint, "worktree": inventory[2],
                       "exact_tip": pin, "decoded_bytes": receipt["transfer"]["payload_bytes"],
                       "chose_exact_pack": receipt.get("reused_blob_pack", False),
                       "exact_deep_verification": True}


results = {}
for name, git, exact, order in (
    ("ravel", a.engine_git, a.engine_commit, ("loose", "auto", "auto", "loose", "loose", "auto")),
    ("qoi", a.codec_git, a.codec_commit, ("auto", "loose", "loose", "auto", "auto", "loose", "loose", "auto")),
    ("entropy", None, None, ("auto", "loose", "loose", "auto", "auto", "loose", "loose", "auto")),
):
    if a.controls_only and name == "ravel":
        continue
    with tempfile.TemporaryDirectory(prefix=f"ravel-adaptive-clone-{name}-") as folder:
        root = Path(folder)
        source = root / "owner"
        if git is not None:
            r(root, "git", "import", git.resolve(strict=True), "--from-commit", exact,
              "--preserve-signed", "--compact-blobs", "--group-metadata", "--into", source)
            pin = r(source, "show", "@")["id"]
        else:
            source.mkdir()
            r(source, "init")
            (source / "entropy.bin").write_bytes(Random(601).randbytes(9 << 20))
            r(source, "add", "entropy.bin")
            pin = r(source, "commit", "-m", "Seeded entropy control", "--author-name", "Fixture",
                    "--author-email", "fixture@example.test")["commit"]
        remote = seed(root, source, pin)
        rows = []
        previous = None
        for index, arm in enumerate(order):
            inventory, row = observe(root, remote, pin, arm, index)
            if previous is not None:
                assert inventory == previous
            previous = inventory
            rows.append(row)
            assert row["chose_exact_pack"] == (name == "ravel" and arm == "auto"), row
        budget = rows[0]["decoded_bytes"]
        rejected = root / "rejected"
        r(root, "remote", "clone", remote, "--expect-head", pin, "--into", rejected,
          "--byte-budget", str(budget - 1), reject=True)
        assert not rejected.exists()
        results[name] = rows

print(json.dumps({"source_git": {"ravel": a.engine_commit, "qoi": a.codec_commit},
                  "sender_worktrees_offline": True, "pair_order_alternated": True,
                  "budget_below_actual_refused_without_destination": True,
                  "cohorts": results}, sort_keys=True))
