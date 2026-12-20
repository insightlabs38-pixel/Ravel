#!/usr/bin/env python3
"""Quiet, paired verification of existing inert checkpoint images."""
import hashlib
import json
import random
import resource
import statistics
import subprocess
import sys
import time
from pathlib import Path

if len(sys.argv) < 5:
    sys.exit("usage: benchmark-checkpoint-inventory.py OLD NEW IMAGE1 IMAGE2 [IMAGE3 ...]")
binaries = [Path(x).resolve(strict=True) for x in sys.argv[1:3]]
images = [Path(x).resolve(strict=True) for x in sys.argv[3:]]
hashes = [hashlib.file_digest(x.open("rb"), "sha256").hexdigest() for x in binaries]
assert len(set(hashes)) == 2, "distinct exact baseline and candidate binaries required"
def run(binary, image):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter_ns()
    observed = subprocess.check_output([binary, "--json", "pool", "verify-checkpoint", image])
    wall = (time.perf_counter_ns() - start) / 1e6
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    return json.loads(observed), 1e3 * (after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime), wall

for image in images:
    rng = random.Random(820)
    expected = run(binaries[0], image)[0]
    assert run(binaries[1], image)[0] == expected
    rows = []
    for _ in range(8):
        order = [0, 1]
        rng.shuffle(order)
        pair = [None, None]
        for arm in order:
            record, cpu_ms, wall_ms = run(binaries[arm], image)
            assert record == expected
            pair[arm] = [cpu_ms, wall_ms]
        rows.append(pair)
    print(json.dumps({"binaries": hashes, "checkpoint": expected["checkpoint"],
                      "median_cpu_ms": [statistics.median(row[i][0] for row in rows) for i in range(2)],
                      "median_wall_ms": [statistics.median(row[i][1] for row in rows) for i in range(2)],
                      "measurements_in_paired_order": rows}, sort_keys=True))
