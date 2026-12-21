#!/usr/bin/env python3
"""Compare automatic and loose Git export using independently pinned local Git."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("source", type=Path)
p.add_argument("tip")
p.add_argument("--expect", choices=["loose", "packed"], required=True)
args = p.parse_args()
ravel = args.ravel.resolve(strict=True)
source = args.source.resolve(strict=True)


def git(at, *words):
    return subprocess.check_output(["git", "-C", at, *words], timeout=240)


def cli(at, *words):
    run = subprocess.run([ravel, "--at", at, "--json", *words], capture_output=True, timeout=300)
    if run.returncode:
        raise RuntimeError(f"{words!r}: {run.stderr.decode(errors='replace')}")
    return json.loads(run.stdout)


def pool_size(root):
    count = logical = allocated = 0
    for folder, _, names in os.walk(root):
        for name in names:
            file = Path(folder, name)
            facts = file.stat()
            count += 1
            logical += facts.st_size
            allocated += getattr(facts, "st_blocks", (facts.st_size + 511) // 512) * 512
    return {"files": count, "logical_bytes": logical, "allocated_bytes": allocated}


with tempfile.TemporaryDirectory(prefix="ravel-adaptive-git-") as t:
    temp = Path(t)
    algorithm = git(source, "rev-parse", "--show-object-format").decode().strip()
    expect = git(source, "rev-parse", f"{args.tip}^{{commit}}").decode().strip()
    ancestry = git(source, "rev-list", "--parents", expect)
    native = temp / "native"
    cli(temp, "git", "import", source, "--from-commit", expect, "--preserve-signed",
        "--preserve-encoding", "--into", native)
    verified = cli(native, "verify", "--deep")["verification"]["objects"]
    experiments = []
    for mode in ("loose", "automatic"):
        export = temp / f"{mode}.git"
        start = time.monotonic()
        extra = ["--loose"] if mode == "loose" else []
        report = cli(native, "git", "export", "--durable", "--algorithm", algorithm,
                     "--into", export, *extra)["export"]
        elapsed = round(time.monotonic() - start, 6)
        packs = sorted((export / "objects" / "pack").glob("*.pack"))
        if mode == "automatic" and args.expect == "packed":
            assert report.get("object_storage") == "pack" and len(packs) == 1
            assert packs[0].with_suffix(".idx").is_file()
        else:
            assert "object_storage" not in report and not packs
        assert git(export, "rev-parse", "main").decode().strip() == expect
        assert git(export, "rev-list", "--parents", "main") == ancestry
        git(export, "fsck", "--full", "--strict")
        experiments.append({"mode": mode, "seconds": elapsed, "export": report,
                            "objects_directory": pool_size(export / "objects"),
                            "exact_git_head_and_ancestry": True, "strict_git_fsck": True})
    assert experiments[0]["export"]["objects"] == experiments[1]["export"]["objects"]
    print(json.dumps({"source_format": algorithm, "source_tip": expect, "expected": args.expect,
                      "source_ancestry_sha256": hashlib.sha256(ancestry).hexdigest(),
                      "native_verified_objects": verified,
                      "trials": experiments}, sort_keys=True))
