#!/usr/bin/env python3
"""Compare verified selected Project export on the same actual RustFS bank."""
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
    meter = Path(os.environ["RAVEL_HOLDOUT_CHILD_USAGE"]).resolve(strict=True)
    now = time.perf_counter_ns()
    proc = subprocess.run([meter, *argv(binary, root, *args)], capture_output=True)
    elapsed = time.perf_counter_ns() - now
    error = proc.stderr.decode()
    assert proc.returncode == 0, error
    usage = [line for line in error.splitlines() if line.startswith("ravel-holdout-usage:")]
    assert len(usage) == 1, error
    _, rss, cpu = usage[0].split(":")
    return json.loads(proc.stdout), elapsed, float(cpu), int(rss)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

tested = [digest(base), digest(trial)]
assert len(set(tested)) == 2, "comparison requires two independently built executables"
print("binary sha256", tested, file=sys.stderr)


with tempfile.TemporaryDirectory(prefix="sparse-segment-stream-", dir=cli_scratch) as tmp:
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
    prefix = str(uuid.uuid4())
    remote = ("remote", "s3", "--endpoint", endpoint, "--bucket", "ravel-fixture", "--prefix", prefix)
    cli(base, project, *remote, "init")
    receipt = cli(base, project, *remote, "project-push", "--from", snap)["project_transfer"]
    project_id = receipt["project"]
    assert receipt["snapshot"] == snap
    into = root / "export"
    cases = (("large", "app/payload", expected["payload"]), ("small", "lib/note", expected["note"]))
    out = csv.writer(sys.stdout, lineterminator="\n")
    if pair == 1:
        out.writerow(("family","pair","implementation","elapsed_ns","cpu_s","rss_kib",
                      "object_bytes","descriptor_bytes","snapshot"))
    for family, selected, wanted in cases:
        arms = (("buffered", base), ("streamed", trial))
        if pair % 2 == 0:
            arms = arms[::-1]
        exact = None
        for label, binary in arms:
            result, elapsed, cpu, rss = timed(binary, root, (
                *remote, "project-export-workspace", "--project", project_id,
                "--expect-snapshot", snap, "--select", selected, "--into", into,
            ))
            chosen = result["workspace_export"]
            assert chosen["snapshot"] == snap and chosen["selected_paths"] == [selected]
            assert chosen["scope"] == "verified_working_path_export"
            assert {p.relative_to(into).as_posix() for p in into.rglob("*") if p.is_file()} == {selected}
            assert digest(into/selected) == wanted
            assert exact is None or result == exact
            exact = result
            out.writerow((family,pair,label,elapsed,f"{cpu:.6f}",rss,
                          result["transferred_object_bytes"],result["transferred_descriptor_bytes"],snap))
            sys.stdout.flush()
            shutil.rmtree(into)
    assert cli(base, project, "project", "snapshot", "show", "main")["snapshot"]["id"] == snap
