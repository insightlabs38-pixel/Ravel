#!/usr/bin/env python3
"""Exact local-remote transfer timings with independent deep verification."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def ravel(exe, root, *args):
    result = subprocess.run([exe, "--json", "--at", root, *args],
                            check=False, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode:
        raise RuntimeError(f"{result.args!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def seed(exe, source, count, size):
    source.mkdir()
    ravel(exe, source, "init")
    paths = []
    for i in range(count):
        name = f"record-{i:05d}"
        (source / name).write_bytes(hashlib.shake_256(name.encode()).digest(size))
        paths.append(name)

    def capture(message, names):
        ravel(exe, source, "add", *names)
        return ravel(exe, source, "commit", "-m", message, "--author-name", "Fixture",
                     "--author-email", "fixture@example.test")["commit"]

    base = capture("exact native base", paths)
    for name in paths[:min(4, len(paths))]:
        with (source / name).open("ab") as handle:
            handle.write(b"changed tail byte across an immutable revision\n")
    return base, capture("changed content", paths[:min(4, len(paths))])


def benchmark(binaries, path, rounds):
    rows = csv.writer(sys.stdout)
    rows.writerow(("family", "operation", "round", "variant", "milliseconds", "objects", "payload_bytes"))
    with tempfile.TemporaryDirectory(prefix="ravel-native-transfer-", dir=path) as temporary:
        root = Path(temporary)
        reference = binaries["before"]
        for family, count, size in (("many", 1024, 1024), ("large", 6, 8 * 1024 * 1024)):
            source = root / family
            base, tip = seed(reference, source, count, size)
            receipts = {}
            for index in range(rounds):
                order = ["before", "after"][::1 if index % 2 == 0 else -1]
                for variant in order:
                    exe = binaries[variant]
                    with tempfile.TemporaryDirectory(prefix="pair-", dir=root) as sandbox:
                        remote = Path(sandbox) / "remote"
                        client = Path(sandbox) / "client"
                        ravel(reference, source, "remote", "init", remote)

                        def measure(name, at, *args):
                            start = time.perf_counter_ns()
                            receipt = ravel(exe, at, *args)["transfer"]
                            elapsed = time.perf_counter_ns() - start
                            # Clone/fetch identify the per-fixture remote UUID, which
                            # legitimately differs across pairs.
                            stable = {k: v for k, v in receipt.items() if k != "source_repository"}
                            if stable != receipts.setdefault(name, stable):
                                raise RuntimeError(f"{family}/{name}: exact receipt differs")
                            rows.writerow((family, name, index + 1, variant, f"{elapsed / 1e6:.3f}",
                                           receipt["objects"], receipt["payload_bytes"]))
                            sys.stdout.flush()

                        measure("full-push", source, "remote", "push", remote, "--from", base)
                        ravel(reference, remote / "data", "verify", "--deep")
                        measure("clone", source, "remote", "clone", remote, "--into", client)
                        ravel(reference, client, "verify", "--deep")
                        measure("thin-push", source, "remote", "push", remote, "--from", tip, "--expect", base)
                        ravel(reference, remote / "data", "verify", "--deep")
                        measure("thin-fetch", client, "remote", "fetch", remote, "--into", "tracking", "--base", base)
                        ravel(reference, client, "verify", "--deep")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("at least two alternating rounds are required")
    benchmark({"before": args.before.resolve(), "after": args.after.resolve()},
              args.scratch.resolve(), args.rounds)


if __name__ == "__main__":
    main()
