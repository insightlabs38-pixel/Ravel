#!/usr/bin/env python3
"""Exercise actual graceful and abrupt supervisor exit in separate processes."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from collections import Counter
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time

TESTS = (
    "deployment_events::presence::tests::graceful_supervisor_shutdown_releases_its_lease_without_expiry",
    "deployment_events::presence::tests::observes_independent_supervisors_and_releases_after_process_exit",
)


def build_test():
    result = subprocess.run(
        ["cargo", "+1.85.1", "test", "--locked", "--lib", "--no-run", "--message-format=json"],
        check=True, stdout=subprocess.PIPE, encoding="utf-8", timeout=900)
    rows = [json.loads(line) for line in result.stdout.splitlines()]
    paths = [Path(row["executable"]) for row in rows if row.get("reason") == "compiler-artifact"
             and row.get("target", {}).get("name") == "ravel" and row.get("profile", {}).get("test")
             and row.get("executable")]
    if len(paths) != 1:
        raise RuntimeError("Cargo did not return exactly one locked Ravel test executable")
    return paths[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--iterations", type=int, default=32)
    parser.add_argument("--workers", type=int, default=4)
    options = parser.parse_args()
    if options.iterations < 1 or options.workers < 1:
        parser.error("iterations and workers must be positive")
    binary = (options.binary or build_test()).resolve(strict=True)
    expected = list(TESTS) * options.iterations

    def run(name):
        step = subprocess.run([binary, "--exact", name, "--test-threads=1"],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if step.returncode or b"1 passed" not in step.stdout:
            raise RuntimeError(f"{name}: {step.stdout.decode(errors='replace')} {step.stderr.decode(errors='replace')}")
        return name

    start = time.perf_counter()
    with ThreadPoolExecutor(max_workers=options.workers) as pool:
        counts = Counter(pool.map(run, expected))
    checksum = hashlib.sha256()
    with binary.open("rb") as stream:
        for data in iter(lambda: stream.read(1 << 20), b""):
            checksum.update(data)
    digest = checksum.hexdigest()
    print(json.dumps({"platform": sys.platform, "test_binary_sha256": digest,
                      "seconds": round(time.perf_counter() - start, 3),
                      "independent_process_checks": dict(counts)}, sort_keys=True))


if __name__ == "__main__":
    main()
