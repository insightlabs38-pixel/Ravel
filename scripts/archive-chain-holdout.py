#!/usr/bin/env python3
"""Measure exact native full/thin chains on real history and a tiny control."""
import argparse
import csv
import hashlib
import json
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

AUTHOR = ("--author-name", "Backup Fixture", "--author-email", "backup@example.test")


def invoke(binary, at, *args):
    return subprocess.run([binary, "--at", str(at), "--json", *args],
                          check=False, capture_output=True)


def checked(binary, at, *args):
    process = invoke(binary, at, *args)
    if process.returncode:
        raise RuntimeError((args, process.returncode, process.stdout.decode(), process.stderr.decode()))
    return json.loads(process.stdout)


def child_cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def verify_args(base, deltas, scratch):
    tail = [x for item in deltas[1:] for x in ["--then", str(item)]]
    return ("bundle", "verify", str(deltas[0]), "--base", str(base), "--scratch", str(scratch), *tail)


def fixture(root, stock, source, revision, opaque, n):
    if opaque:
        git = root / "input.git"
        subprocess.run(["git", "clone", "-q", "--bare", "--no-local", "--no-tags",
                        "--single-branch", "-b", "develop", source, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", revision], check=True)
        native = root / "native"
        checked(stock, root, "git", "import", git, "--branch", "develop", "--into", native)
        history = checked(stock, native, "verify", "--deep")["verification"]["objects"]["commits"]
        assert history > 200, history
        shutil.copyfile(opaque, native / "fixture-archive")
        checked(stock, native, "add", "fixture-archive")
    else:
        native = root / "native"
        native.mkdir()
        checked(stock, native, "init")
    (native / "fixture-position").write_text("base\n")
    checked(stock, native, "add", "fixture-position")
    checked(stock, native, "commit", "-m", "Backup fixture base", *AUTHOR)
    previous = checked(stock, native, "show", "@")["id"]
    base = root / "base.ravel"
    checked(stock, native, "bundle", "write", "--compact", "--into", str(base))
    deltas = []
    for i in range(n):
        (native / "fixture-position").write_text(f"Position {i}\n")
        checked(stock, native, "add", "fixture-position")
        checked(stock, native, "commit", "-m", f"Backup increment {i}", *AUTHOR)
        target = root / f"thin-{i}.ravel"
        extra = ("--compact",) if i % 2 else ()
        checked(stock, native, "bundle", "write", "--base", previous, "--into", str(target), *extra)
        previous = checked(stock, native, "show", "@")["id"]
        deltas.append(target)
    return base, deltas, previous


def check_failures(binary, root, base, deltas, scratch):
    failed = invoke(binary, root, *verify_args(base, [deltas[1], deltas[0]], scratch))
    assert failed.returncode and b"base does not match expected base" in failed.stderr, failed.stderr
    damaged = root / "damaged.ravel"
    changed = bytearray(deltas[-1].read_bytes())
    changed[-1] ^= 1
    damaged.write_bytes(changed)
    failed = invoke(binary, root, *verify_args(base, [*deltas[:-1], damaged], scratch))
    assert failed.returncode != 0 and not failed.stdout, failed
    assert list(scratch.iterdir()) == [], list(scratch.iterdir())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("stock", "candidate", "git", "scratch", "opaque"):
        parser.add_argument(name, type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("revision")
    parser.add_argument("--rounds", type=int, default=8)
    parser.add_argument("--increments", type=int, default=12)
    a = parser.parse_args()
    writer = csv.writer(sys.stdout)
    writer.writerow("family round mode wall_ms cpu_ms base_bytes increments exact_report_sha256".split())
    for family, opaque, n in [("real", a.opaque, a.increments), ("tiny", None, 2)]:
        with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-chain-compare-") as path:
            root = Path(path)
            # Actual run scratch is isolated from archive inputs.
            scratch = root / "scratch"
            scratch.mkdir()
            base, deltas, final = fixture(root, a.stock, a.git, a.revision, opaque, n)
            sizes = [path.stat().st_size for path in [base, *deltas]]
            before = [hashlib.sha256(path.read_bytes()).hexdigest() for path in [base, *deltas]]
            args = verify_args(base, deltas, scratch)
            for i in range(a.rounds):
                arms = [("before", a.stock), ("after", a.candidate)]
                if i % 2:
                    arms.reverse()
                rows = []
                for mode, binary in arms:
                    start_cpu, start = child_cpu(), time.monotonic()
                    report = checked(binary, root, *args)
                    ms, cpu = (time.monotonic() - start) * 1000, (child_cpu() - start_cpu) * 1000
                    assert report["verified_in_scratch"]
                    chain = report["chain"]
                    assert len(chain["increments"]) == n
                    assert chain["increments"][-1]["commit"] == final
                    assert all(x["commit"] == y["base"] for x, y in zip(
                        [chain["base"], *chain["increments"]], chain["increments"]))
                    assert list(scratch.iterdir()) == []
                    digest = hashlib.sha256(json.dumps(report, sort_keys=True).encode()).hexdigest()
                    rows.append((family, i, mode, round(ms, 3), round(cpu, 3), sizes[0], n, digest))
                assert rows[0][-1] == rows[1][-1], rows
                writer.writerows(rows)
                sys.stdout.flush()
            for binary in (a.stock, a.candidate):
                check_failures(binary, root, base, deltas, scratch)
            assert before == [hashlib.sha256(path.read_bytes()).hexdigest() for path in [base, *deltas]]


if __name__ == "__main__":
    main()
