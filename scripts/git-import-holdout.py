#!/usr/bin/env python3
"""Compare exact Git exchange and real durability costs on a native filesystem."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


GIT_ENV = {
    **os.environ,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_AUTHOR_NAME": "Ravel fixture",
    "GIT_AUTHOR_EMAIL": "fixture@example.test",
    "GIT_COMMITTER_NAME": "Ravel fixture",
    "GIT_COMMITTER_EMAIL": "fixture@example.test",
    "GIT_AUTHOR_DATE": "2026-01-02T03:04:05Z",
    "GIT_COMMITTER_DATE": "2026-01-02T03:04:05Z",
}


def run(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, env=GIT_ENV, stderr=subprocess.PIPE)


def fixture(root, files, size):
    root.mkdir()
    run("git", "init", "--quiet", "--object-format=sha1", "-b", "main", cwd=root)
    for i in range(files):
        group = root / f"g{i % 32:02d}"
        group.mkdir(exist_ok=True)
        data = hashlib.shake_256(f"ravel-git-import:{i}".encode()).digest(size)
        (group / f"f{i:05d}").write_bytes(data)
    run("git", "add", ".", cwd=root)
    run("git", "commit", "--quiet", "-m", "deterministic source", cwd=root)
    run("git", "branch", "previous", cwd=root)
    for i in range(0, files, max(1, files // 8)):
        with (root / f"g{i % 32:02d}" / f"f{i:05d}").open("ab") as handle:
            handle.write(b"second revision\n")
    run("git", "add", ".", cwd=root)
    run("git", "commit", "--quiet", "-m", "sparse edit", cwd=root)
    run("git", "tag", "-a", "tested", "-m", "annotated interoperability", cwd=root)
    run("git", "gc", "--quiet", cwd=root)
    return run("git", "show-ref", cwd=root), run("git", "symbolic-ref", "HEAD", cwd=root)


def bench(binaries, scratch, rounds):
    writer = csv.writer(sys.stdout)
    writer.writerow(("family", "round", "variant", "milliseconds"))
    variants = list(binaries)
    with tempfile.TemporaryDirectory(prefix="ravel-git-holdout-", dir=scratch) as tmp:
        root = Path(tmp)
        for family, files, size in (("small", 1536, 1024), ("large", 12, 1048576)):
            source = root / family
            refs, head = fixture(source, files, size)
            expected_report = None
            for index in range(rounds):
                order = variants[:: 1 if index % 2 == 0 else -1]
                with tempfile.TemporaryDirectory(prefix="pair-", dir=root) as pair:
                    for variant in order:
                        exe = binaries[variant]
                        repo = Path(pair) / variant
                        start = time.perf_counter_ns()
                        report = run(exe, "git", "import", source, "--into", repo)
                        elapsed = time.perf_counter_ns() - start
                        if expected_report is None:
                            expected_report = report
                        if report != expected_report:
                            raise RuntimeError(f"{family}: exact import receipt differs")
                        run(exe, "--at", repo, "verify", "--deep")
                        if index == 0:
                            exported = Path(pair) / f"{variant}.git"
                            run(exe, "--at", repo, "git", "export", "--into", exported)
                            if run("git", "show-ref", cwd=exported) != refs:
                                raise RuntimeError(f"{family}: Git refs changed in round-trip")
                            if run("git", "symbolic-ref", "HEAD", cwd=exported) != head:
                                raise RuntimeError(f"{family}: Git HEAD changed in round-trip")
                            run("git", "fsck", "--strict", cwd=exported)
                        writer.writerow((family, index + 1, variant, f"{elapsed / 1e6:.3f}"))
                        sys.stdout.flush()


def bench_export(binaries, scratch, rounds, durable=False):
    writer = csv.writer(sys.stdout)
    writer.writerow(("family", "round", "variant", "milliseconds"))
    variants = list(binaries)
    with tempfile.TemporaryDirectory(prefix="ravel-git-export-holdout-", dir=scratch) as tmp:
        root = Path(tmp)
        for family, files, size in (("small", 1536, 1024), ("large", 12, 1048576)):
            source = root / family
            refs, head = fixture(source, files, size)
            repo = root / f"{family}-native"
            run(binaries["before"], "git", "import", source, "--into", repo)
            expected_report = None
            for index in range(rounds):
                order = variants[:: 1 if index % 2 == 0 else -1]
                with tempfile.TemporaryDirectory(prefix="pair-", dir=root) as pair:
                    for variant in order:
                        exported = Path(pair) / f"{variant}.git"
                        start = time.perf_counter_ns()
                        flags = ["--durable"] if durable and variant == "after" else []
                        report = run(binaries[variant], "--at", repo, "git", "export", "--into", exported, *flags)
                        elapsed = time.perf_counter_ns() - start
                        if expected_report is None:
                            expected_report = report
                        if (report != expected_report
                                or run("git", "show-ref", cwd=exported) != refs
                                or run("git", "symbolic-ref", "HEAD", cwd=exported) != head):
                            raise RuntimeError(f"{family}: export receipt or exact refs changed")
                        run("git", "fsck", "--strict", cwd=exported)
                        writer.writerow((family, index + 1, variant, f"{elapsed / 1e6:.3f}"))
                        sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--export", action="store_true", help="time fresh bare export instead of import")
    parser.add_argument("--durable", action="store_true", help="enable durable export on the after binary")
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("at least two rounds are required to reverse order")
    if args.durable and not args.export:
        parser.error("--durable requires --export")
    try:
        binaries = {"before": args.before.resolve(), "after": args.after.resolve()}
        if args.export:
            bench_export(binaries, args.scratch.resolve(), args.rounds, args.durable)
        else:
            bench(binaries, args.scratch.resolve(), args.rounds)
    except subprocess.CalledProcessError as error:
        sys.stderr.buffer.write(error.stderr)
        raise


if __name__ == "__main__":
    main()
