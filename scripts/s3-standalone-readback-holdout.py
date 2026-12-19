#!/usr/bin/env python3
"""Paired standalone native repository S3 push, retry, and exact clone."""
import csv
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from urllib.parse import urlsplit

stock, trial, asset = [Path(x).resolve(strict=True) for x in sys.argv[1:4]]
pair = int(sys.argv[4])
family = sys.argv[5]
assert family in ("segmented", "small")
endpoint = os.environ["RAVEL_SEGMENT_REAL_LOOPBACK"]
scratch = Path(os.environ["RAVEL_S3_SEGMENT_BENCH_SCRATCH"]).resolve(strict=True)
url = urlsplit(endpoint)
assert (url.scheme, url.hostname, url.username, url.password) == ("http", "127.0.0.1", None, None)
assert url.port and os.environ["RAVEL_S3_TEST_BUCKET"] == "ravel-fixture"


def argv(binary, at, *args):
    return [binary, "--json", "--at", at, *args]


def call(binary, at, *args):
    return json.loads(subprocess.check_output(argv(binary, at, *args)))


def timed(binary, at, args):
    with tempfile.TemporaryFile(dir=scratch) as out, tempfile.TemporaryFile(dir=scratch) as err:
        begin = time.perf_counter_ns()
        proc = subprocess.Popen(argv(binary, at, *args), stdout=out, stderr=err)
        _, status, usage = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - begin
        proc.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        assert proc.returncode == 0, err.read().decode()
        return json.load(out), elapsed, usage.ru_utime + usage.ru_stime, usage.ru_maxrss


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


binaries = (digest(stock), digest(trial))
assert binaries[0] != binaries[1], "expected two independently built executables"
print("binaries", *binaries, file=sys.stderr)
out = csv.writer(sys.stdout, lineterminator="\n")
if pair == 1:
    out.writerow(("family", "pair", "readback", "phase", "elapsed_ns", "cpu_s", "rss_kib",
                  "objects", "payload_bytes", "commit"))
with tempfile.TemporaryDirectory(prefix="standalone-readback-", dir=scratch) as tmp:
    root = Path(tmp)
    src = root / "src"
    src.mkdir()
    call(stock, src, "init")
    with asset.open("rb") as bits:
        if family == "small":
            names = [f"page-{i:04d}.bin" for i in range(512)]
            for name in names:
                sample = bits.read(4096)
                assert len(sample) == 4096
                (src / name).write_bytes(sample)
        else:
            names = ["payload"]
            left, offset, part = (72 << 20) + 17, 0, 8 << 20
            with (src / "payload").open("wb") as f:
                while left:
                    bits.seek(offset)
                    n = min(left, part)
                    sample = bits.read(n)
                    assert len(sample) == n
                    f.write(sample)
                    left -= n
                    offset += 12317
    expected = {n:digest(src / n) for n in names}
    call(stock, src, "add", *names)
    call(stock, src, "commit", "-m", "exact bench payload", "--author-name", "Bench",
         "--author-email", "bench@example.test")
    modes = (("buffered", stock), ("streamed", trial))
    if not pair % 2:
        modes = modes[::-1]
    exact = {}
    for mode, binary in modes:
        prefix = "ravel-repository-readback-fixture/" + str(uuid.uuid4())
        s3 = ("remote", "s3", "--endpoint", endpoint, "--bucket", "ravel-fixture", "--prefix", prefix)
        call(binary, src, *s3, "init")
        commit = None
        for phase in ("upload", "reconcile"):
            guard = ("--expect", commit) if commit is not None else ()
            result, wall, cpu, rss = timed(binary, src, (*s3, "push", "--from", "@", *guard))
            receipt = result["transfer"]
            if commit is not None:
                assert receipt["commit"] == commit and receipt["payload_bytes"] == 0
            commit = receipt["commit"]
            summary = (commit, receipt["objects"], receipt["payload_bytes"])
            if phase in exact:
                assert summary == exact[phase], (family, phase, mode, summary, exact[phase])
            exact[phase] = summary
            out.writerow((family, pair, mode, phase, wall, f"{cpu:.6f}", rss,
                          receipt["objects"], receipt["payload_bytes"], commit))
            sys.stdout.flush()
        clone = root / "clone"
        verified = call(binary, root, *s3, "clone", "--expect-head", commit, "--into", clone)
        assert verified["transfer"]["commit"] == commit
        assert call(binary, clone, "verify", "--deep")["verification"]["objects"]["commits"] == 1
        assert {n:digest(clone/n) for n in names} == expected
        shutil.rmtree(clone)
    assert {n:digest(src/n) for n in names} == expected
