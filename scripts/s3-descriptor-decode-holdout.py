#!/usr/bin/env python3
"""Measure canonical verification of bounded S3-shaped descriptors in fresh children."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def control(output, count):
    # The header is deliberately a fixture value: this is the descriptor
    # decode and inventory component, not a published Project or HTTP test.
    output.write('{"schema":1,"project":"a51f8720-1a26-421c-9f92-57b7c8221747",'
                 '"snapshot":"' + ("7d" * 32) + '","header":"{\\"fixture\\":true}","records":[')
    for index in range(count):
        if index:
            output.write(",")
        output.write(json.dumps({
            "id": f"{index+1:064x}", "kind": 1, "bytes": 4096,
            "etag": f'"{index+1:032x}"', "version": f"v1-fixture-{index+1:016x}",
        }, separators=(",", ":")))
    output.write("]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("test_binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six rotated pairs are required")
    binary, scratch = args.test_binary.resolve(), args.scratch.resolve()
    with binary.open("rb") as executable:
        print("binary", hashlib.file_digest(executable, "sha256").hexdigest(), file=sys.stderr)
    results = csv.writer(sys.stdout, lineterminator="\n")
    results.writerow(("records", "descriptor_bytes", "pair", "arm", "decode_ns", "cpu_s", "peak_rss_kib"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-s3-shape-") as temp:
        fixture = Path(temp) / "project-bank.json"
        for size in (256, 32768, 131072):
            with fixture.open("w", encoding="utf-8", newline="") as output:
                control(output, size)
            with fixture.open("rb") as body:
                print("fixture", size, hashlib.file_digest(body, "sha256").hexdigest(), file=sys.stderr)
            for pair in range(args.rounds):
                arms = ["buffered", "direct", "tiled"]
                offset = pair % len(arms)
                arms = arms[offset:] + arms[:offset]
                if pair % 2:
                    arms.reverse()
                for arm in arms:
                    env = {**os.environ, "RAVEL_S3_DESCRIPTOR": str(fixture),
                           "RAVEL_S3_DESCRIPTOR_ROWS": str(size), "RAVEL_S3_DESCRIPTOR_ARM": arm}
                    args_for_test = [binary, "--exact",
                                     "s3_remote::project_bank::tests::canonical_descriptor_decode_holdout",
                                     "--ignored", "--nocapture"]
                    with tempfile.TemporaryFile() as out:
                        child = subprocess.Popen(args_for_test, env=env, stdout=out, stderr=out)
                        _, status, usage = os.wait4(child.pid, 0)
                        child.returncode = os.waitstatus_to_exitcode(status)
                        out.seek(0)
                        log = out.read().decode()
                    if child.returncode:
                        raise RuntimeError(log)
                    line, = [line for line in log.splitlines() if line.startswith("decode-receipt:")]
                    _, count, length, elapsed = line.split(":")
                    assert int(count) == size and int(length) == fixture.stat().st_size
                    results.writerow((count, length, pair + 1, arm, elapsed,
                                      usage.ru_utime + usage.ru_stime, usage.ru_maxrss))
                    sys.stdout.flush()


if __name__ == "__main__":
    main()
