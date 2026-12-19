#!/usr/bin/env python3
"""Compare exact native verification in paired warm CLI runs on local ext4."""
import argparse
import collections
import csv
import hashlib
import json
import os
import pathlib
import struct
import subprocess
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("scratch", type=pathlib.Path)
p.add_argument("stock", type=pathlib.Path)
p.add_argument("candidate", type=pathlib.Path)
p.add_argument("ripgrep_bare", type=pathlib.Path)
p.add_argument("--prepare-only", action="store_true")
args = p.parse_args()
d = args.scratch.resolve()
stock, candidate = args.stock.resolve(), args.candidate.resolve()
families = ("ripgrep", "compressed_trees", "mostly_raw", "wide_bypass", "blob_dominated")
git_env = dict(os.environ, GIT_AUTHOR_NAME="Benchmark Fixture",
               GIT_AUTHOR_EMAIL="fixture@example.invalid",
               GIT_COMMITTER_NAME="Benchmark Fixture",
               GIT_COMMITTER_EMAIL="fixture@example.invalid",
               GIT_AUTHOR_DATE="2026-12-19T09:00:00Z",
               GIT_COMMITTER_DATE="2026-12-19T09:00:00Z")


def git(repo, *command, data=None):
    return subprocess.run(["git", "--git-dir", str(repo), *command], input=data,
                          check=True, stdout=subprocess.PIPE, env=git_env).stdout.strip()


def verify(binary, repo):
    return subprocess.check_output(
        [str(binary), "--at", str(repo), "--json", "verify", "--deep"]
    )


def import_repo(family, source, branch):
    repo = d / family
    subprocess.run([str(stock), "git", "import", str(source), "--branch", branch,
                    "--into", str(repo)], check=True, stdout=subprocess.PIPE)
    hist = collections.Counter()
    for f in (repo / ".ravel" / "pool" / "objects").glob("??/*"):
        if not f.is_file():
            continue
        with f.open("rb") as fp:
            head = fp.read(24)
        kind, codec, original, _ = struct.unpack("<BBQQ", head[6:24])
        hist[(kind, codec, "wide" if original > 262144 else "small")] += 1
    (d / (family + ".json")).write_bytes(verify(stock, repo))
    return sorted(hist.items())


def fixture(family, width, commits, data):
    repo = d / (family + ".git")
    git(repo, "init", "--bare", "-b", "holdout")
    blob = git(repo, "hash-object", "-w", "--stdin", data=data)
    previous = []
    for i in range(commits):
        names = [f"classified-root-control-shared-prefix-{k:05d}" for k in range(width)]
        names[-1] = f"root-evolution-{i:05d}"
        rows = b"".join(b"100644 blob " + blob + b"\t" + n.encode() + b"\n" for n in names)
        tree = git(repo, "mktree", data=rows)
        parent = git(repo, "commit-tree", tree, *previous,
                     data=f"exact fixture state {i}\n".encode())
        previous = ["-p", parent]
    git(repo, "update-ref", "refs/heads/holdout", parent)
    return import_repo(family, repo, "holdout")


def prepare():
    pin = git(args.ripgrep_bare, "rev-parse", "refs/heads/compat-holdout").decode()
    assert pin == "4ee6dbe422f05025a26388a8a863ba4b99e43bb7", pin
    meta = {"ripgrep_oid": pin}
    meta["ripgrep"] = import_repo("ripgrep", args.ripgrep_bare, "compat-holdout")
    meta["compressed_trees"] = fixture("compressed_trees", 192, 512, b"logical body\n" * 8)
    meta["mostly_raw"] = fixture("mostly_raw", 1, 512, b"logical body\n")
    meta["wide_bypass"] = fixture("wide_bypass", 4800, 12, b"logical body\n")
    meta["blob_dominated"] = fixture("blob_dominated", 10, 96, bytes(range(256)) * 131072)
    assert any(row[2] == "wide" and row[1] == 1 and count > 8
               for row,count in meta["wide_bypass"])
    (d / "fixtures.json").write_text(json.dumps(meta, indent=2) + "\n")


if args.prepare_only:
    prepare()
else:
    writer = csv.writer(__import__("sys").stdout)
    writer.writerow(("family", "block", "order", "which", "wall_ms", "cpu_ms",
                     "rss_kib", "receipt_sha256"))
    for family in families:
        repo = d / family
        receipt = (d / (family + ".json")).read_bytes()
        for binary in (stock, candidate):
            assert verify(binary, repo) == receipt
        for block in range(10):
            pair = (("stock", stock), ("candidate", candidate))
            if block % 2:
                pair = pair[::-1]
            for order, (which, binary) in enumerate(pair):
                start = time.monotonic_ns()
                proc = subprocess.Popen([str(binary), "--at", str(repo), "--json",
                                         "verify", "--deep"], stdout=subprocess.PIPE)
                actual = proc.stdout.read()
                _, status, info = os.wait4(proc.pid, 0)
                proc.returncode = os.waitstatus_to_exitcode(status)
                elapsed = (time.monotonic_ns() - start) / 1e6
                assert not proc.returncode and actual == receipt, (family, which, status)
                writer.writerow((family, block, order, which, round(elapsed, 4),
                                 round((info.ru_utime + info.ru_stime)*1000, 4), info.ru_maxrss,
                                 hashlib.sha256(actual).hexdigest()))
