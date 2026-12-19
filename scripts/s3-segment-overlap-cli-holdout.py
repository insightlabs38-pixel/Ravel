#!/usr/bin/env python3
"""Compare serial and bounded part transfer through the actual private Ravel CLI."""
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

base, trial, asset = [Path(s).resolve(strict=True) for s in sys.argv[1:4]]
pair = int(sys.argv[4])
cli_scratch = Path(os.environ["RAVEL_S3_SEGMENT_BENCH_SCRATCH"]).resolve(strict=True)
endpoint = os.environ["RAVEL_SEGMENT_REAL_LOOPBACK"]
parsed = urlsplit(endpoint)
assert (parsed.scheme, parsed.hostname, parsed.username, parsed.password) == (
    "http", "127.0.0.1", None, None)
assert parsed.port and os.environ["RAVEL_S3_TEST_BUCKET"] == "ravel-fixture"
size = (72 << 20) + 17
part = 8 << 20


def argv(binary, root, *args):
    return [binary, "--json", "--at", root, *args]


def cli(binary, root, *args):
    return json.loads(subprocess.check_output(argv(binary, root, *args), text=True))


def timed(binary, root, args):
    with tempfile.TemporaryFile(dir=cli_scratch) as out, tempfile.TemporaryFile(dir=cli_scratch) as err:
        now = time.perf_counter_ns()
        p = subprocess.Popen(argv(binary, root, *args), stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        elapsed = time.perf_counter_ns() - now
        p.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        assert p.returncode == 0, err.read().decode()
        return json.load(out), elapsed, usage.ru_utime + usage.ru_stime, usage.ru_maxrss


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

tested = [digest(base), digest(trial)]
assert len(set(tested)) == 2, "comparison requires two independently built executables"
print("binary sha256", tested, file=sys.stderr)


with tempfile.TemporaryDirectory(prefix="two-part-project-cli-", dir=cli_scratch) as tmp:
    root = Path(tmp)
    app, lib, project = [root / n for n in ("app", "lib", "project")]
    for directory in (app, lib, project):
        directory.mkdir()
    who = ("--author-name", "Bench", "--author-email", "bench@example.test")
    cli(base, app, "init")
    cli(base, lib, "init")
    with (app / "payload").open("wb") as out, asset.open("rb") as data:
        left, index = size, 0
        while left:
            n = min(left, part)
            data.seek(index * 12317)
            sample = data.read(n)
            assert len(sample) == n
            out.write(sample)
            left -= n
            index += 1
    (lib / "note").write_bytes(b"independent exact component\n")
    expected = {"payload": digest(app / "payload"), "note": digest(lib / "note")}
    for source, path in ((app, "payload"), (lib, "note")):
        cli(base, source, "add", path)
        cli(base, source, "commit", "-m", "initial input", *who)
    cli(base, project, "project", "init", "segments")
    for name, location in (("app", app), ("lib", lib)):
        cli(base, project, "project", "component", "add", name, "--mount", name, "--repo", location)
    snap = cli(base, project, "project", "snapshot", "create")["snapshot"]["id"]
    assert digest(app / "payload") == expected["payload"]
    # Materialization will validate content, and no real source data enters the store.
    out = csv.writer(sys.stdout, lineterminator="\n")
    if pair == 1:
        out.writerow(("pair", "width", "phase", "elapsed_ns", "cpu_s", "rss_kib",
                      "object_bytes", "copied_bytes", "read_bytes", "head_reuses", "snapshot"))
    arms = (("1", base), ("2", trial))
    if pair % 2 == 0:
        arms = arms[::-1]
    exact = {}
    for width, binary in arms:
        prefix = "two-part-cli-fixture/" + str(uuid.uuid4())
        remote = ("remote", "s3", "--endpoint", endpoint, "--bucket", "ravel-fixture", "--prefix", prefix)
        cli(binary, project, *remote, "init")
        for phase, expectation in (("upload", ()), ("witness", ("--expect", snap))):
            response, ns, cpu, rss = timed(binary, project, (
                *remote, "project-push", "--from", snap, *expectation))
            receipt = response["project_transfer"]
            assert receipt["snapshot"] == snap and receipt["repositories"] == 2
            counts = receipt["object_transfer"]
            assert counts["copied_bytes"] > 0 if phase == "upload" else counts["copied_bytes"] == 0
            measure = (receipt["objects"], receipt["object_bytes"], counts)
            if phase in exact:
                assert measure == exact[phase], (phase, exact[phase], measure)
            exact[phase] = measure
            out.writerow((pair, width, phase, ns, f"{cpu:.6f}", rss, receipt["object_bytes"],
                          counts["copied_bytes"], counts.get("provider_object_read_bytes", 0),
                          counts.get("provider_head_reuses", 0), snap))
            sys.stdout.flush()
        # Independent real clone and plain exact materialization after timed stages.
        restore = root / "restore"
        files = root / "files"
        restored = cli(binary, root, *remote, "project-clone", "--project", receipt["project"],
                       "--expect-snapshot", snap, "--into", restore)["project_transfer"]
        assert restored["snapshot"] == snap and restored["repositories"] == 2
        assert cli(binary, restore, "project", "doctor", "--all-refs", "--deep")["verification"]["snapshots"] == 1
        cli(binary, restore, "project", "workspace", "create", "test", "--from", "main")
        cli(binary, restore, "project", "workspace", "materialize", "test", "--into", files)
        assert digest(files / "app/payload") == expected["payload"]
        assert digest(files / "lib/note") == expected["note"]
        shutil.rmtree(files)
        shutil.rmtree(restore)
    assert cli(base, project, "project", "snapshot", "show", "main")["snapshot"]["id"] == snap
