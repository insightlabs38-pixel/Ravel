#!/usr/bin/env python3
"""Measure exact fresh packed and loose bundle restores on a real native history."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile
import time


def argv(tool, at, *args):
    return [tool, "--json", "--at", at, *args]


def execute(command):
    proc = subprocess.run(command, capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError(f"{command!r}: {proc.stderr}")
    return json.loads(proc.stdout)


def timed(command):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        proc = subprocess.Popen(command, stdout=out, stderr=err)
        _, status, usage = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - start
        proc.returncode = os.waitstatus_to_exitcode(status)
        if proc.returncode:
            err.seek(0)
            raise RuntimeError(err.read().decode())
        out.seek(0)
        return json.load(out), elapsed, usage.ru_utime + usage.ru_stime, usage.ru_maxrss


def digest(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def tree_material(root):
    manifest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        assert not path.is_symlink(), path
        if path.is_file():
            name = path.relative_to(root).as_posix().encode()
            stat = path.stat()
            manifest.update(len(name).to_bytes(4, "little") + name)
            manifest.update(stat.st_size.to_bytes(8, "little"))
            manifest.update(bytes([bool(stat.st_mode & 0o111)]))
            manifest.update(bytes.fromhex(digest(path)))
    return manifest.hexdigest()


def allocated(root):
    seen = set()
    blocks = 0
    nodes = 0
    files = 0
    for folder, dirs, leaves in os.walk(root):
        if folder == os.fspath(root):
            dirs_and_files = [root]
        else:
            dirs_and_files = []
        dirs_and_files.extend(Path(folder, p) for p in dirs + leaves)
        for path in dirs_and_files:
            try:
                stat = path.lstat()
            except FileNotFoundError:
                continue  # Sampling a private, growing stage, not a verification walk.
            key = (stat.st_dev, stat.st_ino)
            if key not in seen:
                seen.add(key)
                blocks += stat.st_blocks
                nodes += 1
                files += int(path.is_file())
    return (blocks * 512, nodes, files)


def sample_peak(command, stage):
    # An independent non-timing run. Directory sampling would vary the actual
    # restore latency and is never overlapped with reported timed trials.
    with tempfile.TemporaryFile() as errors:
        process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=errors)
        peak = 0
        count = 0
        while process.poll() is None:
            peak = max(peak, allocated(stage)[0])
            count += 1
            time.sleep(0.01)
        if process.returncode:
            errors.seek(0)
            raise RuntimeError(errors.read().decode())
        return max(peak, allocated(stage)[0]), count


def prepare(tool, src, pin, root, mixed):
    git = root / "fixture.git"
    subprocess.run(["git", "clone", "--quiet", "--bare", "--single-branch", "--no-tags",
                    "--no-local", "-b", "develop", src, git], check=True)
    subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", pin], check=True)
    native = root / "native"
    execute(argv(tool, root, "git", "import", git, "--into", native))
    shutil.rmtree(git)
    if mixed:
        (native / "opaque-control").mkdir()
        rng = random.Random(13127531)
        inputs = []
        for idx, size in enumerate([256 + i % 113 for i in range(512)] +
                                   [(4 << 20) + i for i in range(4)]):
            path = f"opaque-control/record-{idx:04}"
            (native / path).write_bytes(rng.randbytes(size))
            inputs.append(path)
        execute(argv(tool, native, "add", *inputs))
        execute(argv(tool, native, "commit", "-m", "Deterministic opaque control",
                     "--author-name", "Packed Fixture", "--author-email", "pack@example.test"))
    exact = execute(argv(tool, native, "show", "@"))
    verified = execute(argv(tool, native, "verify", "--deep"))["verification"]["objects"]
    bundle = root / "restore.bundle"
    receipt = execute(argv(tool, native, "bundle", "write", "@", "--compact", "--into", bundle))["bundle"]
    assert receipt["commit"] == exact["id"]
    check = root / "expected"
    execute(argv(tool, native, "materialize", "@", "--into", check))
    tree_bytes = tree_material(check)
    shutil.rmtree(check)
    shutil.rmtree(native)
    return bundle, receipt, exact, verified, tree_bytes


def run(tool, src, pin, scratch, rounds, legacy, candidate):
    info = execute(argv(tool, scratch, "build-info"))
    print("executable", digest(tool), "source", pin, "build", json.dumps(info, sort_keys=True),
          "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch],
                                                text=True).splitlines()[0], file=sys.stderr)
    if legacy:
        print("legacy", digest(legacy), file=sys.stderr)
    if candidate:
        print("candidate", digest(candidate), "build",
              json.dumps(execute(argv(candidate, scratch, "build-info")), sort_keys=True), file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "pair", "layout", "elapsed_ns", "cpu_s", "rss_kib", "allocated_bytes",
                  "retained_inodes", "retained_files", "bundle_bytes", "objects", "blobs",
                  "tree", "tree_file_receipt", "pack", "peak_sample_bytes", "samples"))
    for family in ("history", "mixed"):
        with tempfile.TemporaryDirectory(dir=scratch, prefix="packed-restore-") as temp:
            root = Path(temp)
            bundle, expected, exact, verified, tree_bytes = prepare(
                tool, src, pin, root, family == "mixed")
            stage = root / "destination"
            stage.mkdir()
            receiver = stage / "repo"
            expected_pack = None
            for pair in range(1, rounds + 2):
                sampling = pair == rounds + 1
                rotation = ("ordinary", "packed", "streamed") if candidate else ("ordinary", "packed")
                offset = (pair - 1) % len(rotation)
                order = rotation[offset:] + rotation[:offset]
                if candidate and pair % 2 == 0:
                    order = order[::-1]
                for variant in order:
                    opts = ("--packed",) if variant != "ordinary" else ()
                    executor = candidate if variant == "streamed" else tool
                    command = argv(executor, root, "bundle", "restore", bundle, "--into", receiver, *opts)
                    pack = ""
                    if sampling:
                        peak, samples = sample_peak(command, stage)
                        ns, cpu, rss = "", "", ""
                    else:
                        result, ns, cpu, rss = timed(command)
                        assert result["bundle"] == expected
                        if opts:
                            assert result["minimum_repository_schema"] == 17
                            assert result["pack"]["entries"] == verified["blobs"]
                            pack = result["pack"]["pack"]
                            if expected_pack is None:
                                expected_pack = pack
                            assert pack == expected_pack, "changed physical pack under identical input"
                        peak = samples = ""
                    assert execute(argv(executor, receiver, "show", "@")) == exact
                    assert execute(argv(executor, receiver, "verify", "--deep"))["verification"]["objects"] == verified
                    alloc, nodes, files = allocated(receiver)
                    work = stage / "materialized"
                    execute(argv(executor, receiver, "materialize", "@", "--into", work))
                    assert tree_material(work) == tree_bytes
                    if legacy and pair == 1:
                        prior = subprocess.run(argv(legacy, receiver, "verify", "--deep"),
                                               text=True, capture_output=True)
                        if opts:
                            assert prior.returncode and "unknown SQLite repository schema version" in prior.stderr
                        else:
                            assert prior.returncode == 0, prior.stderr
                    out.writerow((family, "peak" if sampling else pair, variant, ns, cpu, rss,
                                  alloc, nodes, files, bundle.stat().st_size, expected["objects"],
                                  verified["blobs"], exact["root"], tree_bytes, pack, peak, samples))
                    sys.stdout.flush()
                    shutil.rmtree(work)
                    shutil.rmtree(receiver)
                    assert not any(stage.iterdir()), "restore left private stages after success"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ("binary", "git_source"):
        parser.add_argument(label, type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--legacy", type=Path)
    parser.add_argument("--streaming-candidate", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 4:
        parser.error("at least four alternating pairs required")
    if args.streaming_candidate and (args.rounds < 6 or args.rounds % 6):
        parser.error("the three-way comparison requires groups of six rotated trials")
    run(args.binary.resolve(), args.git_source.resolve(), args.pin, args.scratch.resolve(),
        args.rounds, args.legacy.resolve() if args.legacy else None,
        args.streaming_candidate.resolve() if args.streaming_candidate else None)
