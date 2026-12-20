#!/usr/bin/env python3
"""Paired full add operations for fenced loose staging, using fresh repos."""
import argparse
import json
from pathlib import Path
import resource
import subprocess
import tempfile
import time


def add(binary, scratch, size):
    with tempfile.TemporaryDirectory(prefix="ravel-stage-holdout-", dir=scratch) as folder:
        path = Path(folder)
        subprocess.run([binary, "init"], cwd=path, check=True, capture_output=True)
        with (path / "fixture").open("wb") as file:
            for i in range(0, size, 1 << 20):
                file.write(bytes([i // (1 << 20) % 251]) * min(1 << 20, size - i))
        start = time.monotonic()
        a = resource.getrusage(resource.RUSAGE_CHILDREN)
        receipt = subprocess.check_output([binary, "--json", "add", "fixture"], cwd=path)
        b = resource.getrusage(resource.RUSAGE_CHILDREN)
        return {
            "wall_ms": round((time.monotonic() - start) * 1000, 3),
            "cpu_ms": round((b.ru_utime + b.ru_stime - a.ru_utime - a.ru_stime) * 1000, 3),
            "object": json.loads(receipt)["staged"][0]["object"],
            "managed_shelf_created": (path / ".ravel/pool/staging-loose-blob-v1").is_dir(),
        }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("reference", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--pairs", type=int, default=6)
    args = p.parse_args()
    bins = {"reference": args.reference.resolve(), "candidate": args.candidate.resolve()}
    if bins["reference"].read_bytes() == bins["candidate"].read_bytes():
        p.error("the exact binaries must differ")
    for size in [4096, 256 << 10, 64 << 20]:
        for i in range(args.pairs):
            order = ["reference", "candidate"]
            if i % 2:
                order.reverse()
            rows = {key: add(bins[key], args.scratch, size) for key in order}
            assert rows["reference"]["object"] == rows["candidate"]["object"]
            assert not rows["reference"]["managed_shelf_created"]
            assert rows["candidate"]["managed_shelf_created"] == (size >= 16 << 20)
            print(json.dumps({"bytes": size, "pair": i, "order": order, **rows}, sort_keys=True))


if __name__ == "__main__":
    main()
