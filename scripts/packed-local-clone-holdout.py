#!/usr/bin/env python3
"""Compare normal local clone to an owned staged packed-restore composition."""
import argparse
import csv
import hashlib
from itertools import permutations
import json
import os
from pathlib import Path
import resource
import shutil
import stat
import subprocess
import sys
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
for key in ("tool", "source", "scratch"):
    p.add_argument(key, type=lambda value: Path(value).resolve(strict=True))
p.add_argument("revision")
p.add_argument("--pairs", type=int, default=6)
p.add_argument("--case", choices=["real", "tiny"])
p.add_argument("--direct", action="store_true", help="compare the native packed route rather than the stitched model")
p.add_argument("--serial-packed", type=lambda value: Path(value).resolve(strict=True),
               help="include an exact older serial direct-packed build")
p.add_argument("--legacy", type=lambda value: Path(value).resolve(strict=True),
               help="an exact schema-v16 CLI for the fenced-reader refusal control")
a = p.parse_args()
if a.serial_packed and not a.direct:
    p.error("--serial-packed requires --direct")

def cli(at, *cmd, tool=None):
    result = subprocess.run([tool or a.tool, "--json", "--at", at, *map(str, cmd)], capture_output=True)
    assert result.returncode == 0, (cmd, result.stdout, result.stderr)
    return json.loads(result.stdout)

def cpu():
    data = resource.getrusage(resource.RUSAGE_CHILDREN)
    return data.ru_utime + data.ru_stime

def workspace(root):
    rows = []
    for entry in sorted(root.rglob("*")):
        rel = entry.relative_to(root)
        if ".ravel" in rel.parts or not entry.is_file():
            continue
        mode = bool(entry.stat().st_mode & stat.S_IXUSR)
        rows.append((str(rel), mode, hashlib.sha256(entry.read_bytes()).hexdigest()))
    return rows

def allocation(root):
    return sum(p.stat().st_blocks * 512 for p in root.rglob("*"))

def sync(dir):
    fd = os.open(dir, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("case", "source_commits", "pair", "order", "variant", "objects",
                 "wall_ns", "cpu_s", "retained_allocated_metadata", "temporary_wire_bytes"))
with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-packed-clone-model-") as tmp:
    top = Path(tmp)
    cases = []
    if a.case != "tiny":
        root, donor = top / "native-source", top / "git-input"
        subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-local",
                        "--no-tags", "-b", "develop", a.source, donor], check=True)
        subprocess.run(["git", "-C", donor, "update-ref", "refs/heads/develop", a.revision], check=True)
        cli(top, "git", "import", donor, "--branch", "develop", "--into", root)
        cases.append(("real", root))
    if a.case != "real":
        small = top / "tiny-source"
        small.mkdir()
        cli(small, "init")
        (small / "one").write_bytes(b"isolated tiny clone control\n")
        cli(small, "add", "one")
        cli(small, "commit", "-m", "tiny", "--author-name", "Fixture", "--author-email", "fixture@example.invalid")
        cases.append(("tiny", small))
    for label, source in cases:
        remote, sample = top / f"{label}-remote", top / f"{label}-sample"
        cli(top, "remote", "init", remote)
        cli(source, "remote", "push", remote, "--from", "@", "--branch", "main")
        receipt = cli(top, "remote", "clone", remote, "--branch", "main", "--into", sample)["transfer"]
        expected = workspace(sample)
        verification = cli(sample, "verify", "--deep")["verification"]["objects"]
        tip = cli(sample, "show", "@")["id"]
        shutil.rmtree(sample)
        assert expected
        for pair in range(a.pairs):
            modes = ("normal", "direct-packed" if a.direct else "archive-packed")
            if a.serial_packed:
                modes += ("serial-packed",)
            orders = tuple(permutations(modes))
            for order, mode in enumerate(orders[pair % len(orders)]):
                stage = top / f"stage-{label}-{pair}-{mode}"
                into = top / f"out-{label}-{pair}-{mode}"
                begin, cpu0 = time.monotonic_ns(), cpu()
                wire = 0
                if mode == "normal":
                    observed = cli(top, "remote", "clone", remote, "--branch", "main", "--into", into)["transfer"]
                elif mode in ("direct-packed", "serial-packed"):
                    packed = cli(top, "remote", "clone", remote, "--branch", "main", "--packed", "--into", into,
                                 tool=a.serial_packed if mode == "serial-packed" else None)
                    assert packed["minimum_repository_schema"] == 17
                    assert packed["pack"]["entries"] == verification["blobs"]
                    observed = packed["transfer"]
                else:
                    stage.mkdir()
                    data, native, work = stage / "full.bundle", stage / "native", stage / "checkout"
                    cli(remote / "data", "bundle", "write", tip, "--compact", "--into", data)
                    wire = data.stat().st_size
                    reported = cli(top, "bundle", "restore", data, "--packed", "--into", native)
                    observed = reported["bundle"]
                    cli(native, "materialize", tip, "--into", work)
                    os.rename(native / ".ravel", work / ".ravel")
                    sync(work)
                    os.rename(work, into)
                    sync(stage)
                    sync(top)
                    shutil.rmtree(stage)
                elapsed, consumed = time.monotonic_ns() - begin, cpu() - cpu0
                for field in ("objects", "payload_bytes", "commit", "source_repository"):
                    assert observed[field] == receipt[field], (field, receipt, observed)
                assert workspace(into) == expected
                assert cli(into, "show", "@")["id"] == tip
                assert cli(into, "verify", "--deep")["verification"]["objects"] == verification
                if a.legacy and pair == 0 and mode == "direct-packed":
                    database = into / ".ravel/state.sqlite"
                    if not database.is_file():
                        database = next((into / ".ravel").glob("*.sqlite"))
                    exact = database.read_bytes()
                    for command in [("verify", "--deep"), ("add", expected[0][0])]:
                        out = subprocess.run([a.legacy, "--json", "--at", into, *command],
                                             capture_output=True)
                        assert out.returncode and b"SQLite repository schema version" in out.stderr, out
                    assert database.read_bytes() == exact
                writer.writerow((label, verification["commits"], pair, order, mode, observed["objects"],
                                 elapsed, consumed, allocation(into / ".ravel"), wire))
                sys.stdout.flush()
                shutil.rmtree(into)
        shutil.rmtree(remote)
