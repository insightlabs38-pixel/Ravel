#!/usr/bin/env python3
"""Matched native/Git linear rewrites on real repository history."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tempfile
import time


def git(repo, *args, **kwargs):
    # Isolated fixture identity; no user hooks, signing, or network.
    return subprocess.run(["git", "-C", repo, "-c", "user.name=Fixture",
                           "-c", "user.email=fixture@example.test", "-c", "commit.gpgsign=false",
                           "-c", "core.hooksPath=/dev/null", "-c", "rerere.enabled=false",
                           *args], check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          **kwargs).stdout


def ravel(binary, at, *args):
    return subprocess.run([binary, "--at", at, "--json", *args], check=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout


def commit(repo, name, value):
    (repo / name).write_bytes(value)
    git(repo, "add", name)
    git(repo, "commit", "--quiet", "-m", "Fixture " + name)


def cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def output_key(root, paths):
    h = hashlib.sha256()
    for path in paths:
        file = root / path
        assert file.is_file() and not file.is_symlink(), path
        name = path.encode()
        data = file.read_bytes()
        h.update(len(name).to_bytes(4, "little") + name)
        h.update(len(data).to_bytes(8, "little") + data)
        h.update(bytes([bool(file.stat().st_mode & 0o111)]))
    return h.hexdigest()


def file_hash(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def bench(binary, source, pin, scratch, rounds, candidate):
    result = csv.writer(sys.stdout, lineterminator="\n")
    result.writerow(("source_commits", "pair", "engine", "elapsed_ns", "cpu_s", "tree"))
    print("source", pin, "binary", file_hash(binary),
          "candidate", file_hash(candidate) if candidate else "-",
          "Git", subprocess.check_output(["git", "--version"], text=True).strip(),
          "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch], text=True).strip(),
          file=sys.stderr)
    for count in (2, 12):
        with tempfile.TemporaryDirectory(prefix="matched-active-rebase-", dir=scratch) as tmp:
            temp = Path(tmp)
            template = temp / "git-template"
            subprocess.run(["git", "clone", "--quiet", "--no-local", "--single-branch", "--no-tags",
                            "-b", "develop", source, template], check=True)
            git(template, "reset", "--hard", pin)
            git(template, "branch", "base", pin)
            git(template, "switch", "-c", "upstream", pin)
            commit(template, "upstream-fixture.txt", b"independent destination change\n")
            git(template, "switch", "-c", "topic", pin)
            for i in range(count):
                commit(template, f"topic-fixture-{i:03}.txt", f"retained topic step {i}\n".encode())
            paths = sorted({
                os.fsdecode(p)
                for rev in ("topic", "upstream")
                for p in git(template, "ls-tree", "-r", "--name-only", "-z", rev).split(b"\0")
                if p
            })
            native = temp / "native-template"
            ravel(binary, temp, "git", "import", template, "--into", native)
            archive = temp / "topic.tar"
            git(template, "archive", "--format=tar", "-o", archive, "topic")
            subprocess.run(["tar", "-xf", archive, "-C", native], check=True)
            expected_tree = None
            for pair in range(1, rounds + 1):
                if candidate:
                    rotated = ("Git", "Ravel", "Candidate")
                    shift = (pair - 1) % len(rotated)
                    order = rotated[shift:] + rotated[:shift]
                    if pair % 2 == 0:
                        order = order[::-1]
                else:
                    order = ("Git", "Ravel") if pair % 2 else ("Ravel", "Git")
                for engine in order:
                    replica = temp / "work"
                    shutil.copytree(template if engine == "Git" else native, replica)
                    start_cpu, start_wall = cpu_seconds(), time.perf_counter_ns()
                    if engine == "Git":
                        git(replica, "rebase", "--no-rebase-merges", "--no-autostash",
                            "--onto", "upstream", "base", "topic")
                    else:
                        tool = candidate if engine == "Candidate" else binary
                        ravel(tool, replica, "rebase", "--base", "branch:base", "--onto",
                              "branch:upstream", "--committer-name", "Fixture",
                              "--committer-email", "fixture@example.test")
                    elapsed, cpu = time.perf_counter_ns() - start_wall, cpu_seconds() - start_cpu
                    if engine == "Git":
                        assert git(replica, "status", "--porcelain") == b""
                        assert git(replica, "rev-list", "--count", "upstream..topic").strip() == str(count).encode()
                    else:
                        ravel(tool, replica, "verify", "--deep")
                    key = output_key(replica, paths)
                    if expected_tree is None:
                        expected_tree = key
                    assert key == expected_tree
                    result.writerow((count, pair, engine, elapsed, f"{cpu:.6f}", key))
                    sys.stdout.flush()
                    shutil.rmtree(replica)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("git_repo", type=Path)
    parser.add_argument("source_revision")
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--candidate", type=Path)
    args = parser.parse_args()
    if args.rounds < 4:
        parser.error("at least four alternating pairs required")
    bench(args.ravel.resolve(), args.git_repo.resolve(), args.source_revision,
          args.scratch.resolve(), args.rounds, args.candidate.resolve() if args.candidate else None)
