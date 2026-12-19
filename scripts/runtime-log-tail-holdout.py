#!/usr/bin/env python3
"""Compare last recorded lines of one actual near-cap trusted local task log."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, digest = (helpers[k] for k in ("argv", "execute", "digest"))
p = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
a = p.parse_args()
assert digest(a.baseline) != digest(a.candidate)
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("take", "round", "arm", "wall_ns", "cpu_s", "rss_kib", "output_bytes", "suffix_hash"))

def timed(exe, at, *command):
    with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as error:
        start = time.perf_counter_ns()
        child = subprocess.Popen([exe, "--at", at, *command], stdout=output, stderr=error)
        _, status, usage = os.wait4(child.pid, 0)
        elapsed = time.perf_counter_ns() - start
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            error.seek(0)
            raise ValueError(error.read())
        output.seek(0)
        return output.read(), elapsed, usage.ru_stime + usage.ru_utime, usage.ru_maxrss

with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-log-tail-") as d:
    root = Path(d)
    def old(*command):
        return execute(argv(a.baseline, root, *command))
    old("init")
    regular = b"ordinary progress from a local deterministic task\n" * 21_000
    fixture = regular[:1_044_512] + b"\n\nterminal tail row\nlast row without newline"
    (root / "fixture.log").write_bytes(fixture)
    (root / "pipeline.toml").write_text("""schema=1
name='log-output'
[[tasks]]
name='emit'
argv=['/bin/sh','-c','cat fixture.log; printf "warning\\nlast stderr" >&2']
""")
    old("add", "fixture.log", "pipeline.toml")
    old("commit", "-m", "real near-cap log fixture", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    run = old("pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    assert run["state"] == "succeeded"
    cmd = ("pipeline", "logs", run["id"], "emit")
    got, *_ = timed(a.baseline, root, *cmd)
    assert got == fixture
    for n in (3, 64):
        expected = b"\n".join(fixture.split(b"\n")[-n:])
        for pair in range(10):
            arms = (("baseline", a.baseline), ("candidate", a.candidate))
            for label, binary in (arms if pair % 2 == 0 else arms[::-1]):
                flags = ("--tail", str(n)) if label == "candidate" else ()
                raw, elapsed, cpu, rss = timed(binary, root, *cmd, *flags)
                data = raw if flags else b"\n".join(raw.split(b"\n")[-n:])
                assert data == expected
                out.writerow((n, pair, label, elapsed, cpu, rss, len(raw),
                              hashlib.sha256(data).hexdigest()))
                sys.stdout.flush()
    assert json.loads(subprocess.check_output(
        argv(a.candidate, root, *cmd, "--stderr", "--tail", "1")
    ))["text"] == "last stderr"
