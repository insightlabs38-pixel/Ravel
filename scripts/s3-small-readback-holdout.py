#!/usr/bin/env python3
"""Matched small-body control: actual authenticated Project S3 CLI and restore."""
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

stock, trial, archive = [Path(x).resolve(strict=True) for x in sys.argv[1:4]]
pair = int(sys.argv[4])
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
        start = time.perf_counter_ns()
        proc = subprocess.Popen(argv(binary, at, *args), stdout=out, stderr=err)
        _, code, usage = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - start
        proc.returncode = os.waitstatus_to_exitcode(code)
        out.seek(0)
        err.seek(0)
        assert proc.returncode == 0, err.read().decode()
        return json.load(out), elapsed, usage.ru_stime + usage.ru_utime, usage.ru_maxrss


def exact_files(path):
    h = hashlib.sha256()
    for file in sorted(path.iterdir()):
        h.update(file.name.encode())
        h.update(file.read_bytes())
    return h.hexdigest()


def binary_digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


tested = (binary_digest(stock), binary_digest(trial))
if tested[0] == tested[1]:
    raise ValueError("small readback comparison requires distinct benchmark binaries")
print("binaries", *tested, file=sys.stderr)

out = csv.writer(sys.stdout, lineterminator="\n")
if pair == 1:
    out.writerow(("pair", "readback", "phase", "elapsed_ns", "cpu_s", "rss_kib",
                  "object_bytes", "copied_bytes", "read_bytes", "head_reuses", "snapshot"))
with tempfile.TemporaryDirectory(prefix="small-project-readback-", dir=scratch) as tmp:
    root = Path(tmp)
    source, project = root / "src", root / "project"
    source.mkdir()
    project.mkdir()
    call(stock, source, "init")
    names = [f"data-{i:04d}.bin" for i in range(512)]
    with archive.open("rb") as file:
        for name in names:
            data = file.read(4096)
            assert len(data) == 4096
            (source / name).write_bytes(data)
    expected = hashlib.sha256()
    for name in names:
        expected.update(name.encode())
        expected.update((source / name).read_bytes())
    expected = expected.hexdigest()
    call(stock, source, "add", *names)
    call(stock, source, "commit", "-m", "opaque fixture pages",
         "--author-name", "Fixture", "--author-email", "fixture@example.test")
    call(stock, project, "project", "init", "small-project")
    call(stock, project, "project", "component", "add", "pages", "--mount", "pages", "--repo", source)
    snap = call(stock, project, "project", "snapshot", "create")["snapshot"]["id"]
    arms = (("buffered", stock), ("streamed", trial))
    if pair % 2 == 0:
        arms = arms[::-1]
    exact = {}
    for arm, binary in arms:
        args = ("remote", "s3", "--endpoint", endpoint, "--bucket", "ravel-fixture",
                "--prefix", f"small-project-readback/{uuid.uuid4()}")
        call(binary, project, *args, "init")
        for phase, guard in (("upload", ()), ("witness", ("--expect", snap))):
            report, wall, cpu, memory = timed(binary, project, (
                *args, "project-push", "--from", snap, *guard))
            receipt = report["project_transfer"]
            assert receipt["snapshot"] == snap and receipt["repositories"] == 1
            counts = receipt["object_transfer"]
            if phase in exact:
                assert counts == exact[phase]
            exact[phase] = counts
            out.writerow((pair, arm, phase, wall, f"{cpu:.6f}", memory, receipt["object_bytes"],
                          counts["copied_bytes"], counts.get("provider_object_read_bytes", 0),
                          counts.get("provider_head_reuses", 0), snap))
            sys.stdout.flush()
        received, files = root / "received", root / "files"
        restored = call(binary, root, *args, "project-clone", "--project", receipt["project"],
                        "--expect-snapshot", snap, "--into", received)["project_transfer"]
        assert restored["snapshot"] == snap
        assert call(binary, received, "project", "doctor", "--all-refs", "--deep")["verification"]["snapshots"] == 1
        call(binary, received, "project", "workspace", "create", "view", "--from", "main")
        call(binary, received, "project", "workspace", "materialize", "view", "--into", files)
        assert exact_files(files / "pages") == expected
        shutil.rmtree(files)
        shutil.rmtree(received)
    assert call(stock, project, "project", "snapshot", "show", "main")["snapshot"]["id"] == snap
