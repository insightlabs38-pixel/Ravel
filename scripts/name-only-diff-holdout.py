#!/usr/bin/env python3
"""Verify path-only diff against ordinary Ravel content diff and Git paths."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
       "LC_ALL": "C", "GIT_TERMINAL_PROMPT": "0"}


def invoke(args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=ENV).stdout


def binary_data(path, change):
    with path.open("wb") as file:
        for n in range(384):
            data = hashlib.shake_256(f"revision-list-large-{n}".encode()).digest(65536)
            if n == 256 and change:
                data = data[:-1] + bytes([data[-1] ^ 1])
            file.write(data)


def measure(source, pin, exe, scratch, rounds):
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "round", "variant", "elapsed_ns", "changed_paths"))
    with exe.open("rb") as file:
        print("binary", hashlib.file_digest(file, "sha256").hexdigest(), file=sys.stderr)
    for family in ("actual_history", "one_large_edit", "equal_revision"):
        with tempfile.TemporaryDirectory(prefix="ravel-name-only-", dir=scratch) as slot:
            root = Path(slot)
            native, git = root / "native", root / "git.git"
            r = lambda at, *args: [str(exe), "--json", "--at", str(at), *args]
            if family == "actual_history":
                invoke(["git", "-c", "protocol.file.allow=always", "clone", "--quiet",
                        "--bare", "--single-branch", "--no-tags", "-b", "develop",
                        "--no-local", str(source), str(git)])
                invoke(["git", "-C", str(git), "update-ref", "refs/heads/develop", pin])
                invoke(["git", "-C", str(git), "branch", "base", f"{pin}~16"])
                invoke(r(root, "git", "import", str(git), "--into", str(native)))
                git_command = ["git", "-C", str(git), "diff", "--name-only",
                               "--no-renames", "-z", "base", "develop"]
                start = "base"
                expected = {p.decode() for p in invoke(git_command).split(b"\0") if p}
            else:
                native.mkdir()
                invoke(r(native, "init"))
                binary_data(native / "large", False)
                invoke(r(native, "add", "large"))
                def commit(label):
                    return json.loads(invoke(r(native, "commit", "-m", label,
                        "--author-name", "Fixture", "--author-email", "fixture@example.test")))["commit"]
                first = commit("24 MiB exact base")
                binary_data(native / "large", True)
                invoke(r(native, "add", "large"))
                commit("one byte edit")
                start = first if family == "one_large_edit" else "@"
                expected = {"large"} if family == "one_large_edit" else set()
            variants = ["ravel_stat", "ravel_name"] + (["git_name"] if family == "actual_history" else [])
            for i in range(rounds):
                # Rotate all six permutations on the actual three-way comparison.
                if len(variants) == 3:
                    from itertools import permutations
                    order = list(permutations(variants))[i % 6]
                else:
                    order = variants[::1 if i % 2 == 0 else -1]
                for variant in order:
                    chosen = git_command if variant == "git_name" else r(
                        native, "diff", "--from", start, "--to", "@",
                        "--name-only" if variant == "ravel_name" else "--stat",
                    )
                    begin = time.perf_counter_ns()
                    data = invoke(chosen)
                    elapsed = time.perf_counter_ns() - begin
                    if variant == "git_name":
                        names = {p.decode() for p in data.split(b"\0") if p}
                    else:
                        report = json.loads(data)
                        if variant == "ravel_name":
                            assert report["payload_verified"] is False
                            names = set(report["paths"])
                        else:
                            names = {name for row in report["paths"]
                                     for name in (row["path"], row.get("prior_path")) if name}
                    assert names == expected, (family, variant, names ^ expected)
                    out.writerow((family,i+1,variant,elapsed,len(names)))
                    sys.stdout.flush()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("pin")
    p.add_argument("binary", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=12)
    a = p.parse_args()
    if a.rounds < 6 or a.rounds % 6 != 0:
        p.error("choose a multiple of six rounds")
    try:
        measure(a.source.resolve(), a.pin, a.binary.resolve(), a.scratch.resolve(), a.rounds)
    except subprocess.CalledProcessError as e:
        sys.stderr.buffer.write(e.stderr)
        raise


if __name__ == "__main__":
    main()
