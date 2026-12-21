#!/usr/bin/env python3
"""Match exact native first-parent path results against Git on a pinned linear fixture."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def command(tool, repo, *args):
    return [tool, "--at", repo, "--json", *args]


def read(argv):
    result = subprocess.run(argv, capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f"{argv}: {result.stderr}")
    return result.stdout


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def native_pairs(output):
    return sorted((row["seconds"], row["subject"]) for row in output["commits"])


def main(prior, after, git_source, pin, scratch, rounds):
    print("before", digest(prior), "after", digest(after), "pin", pin,
          "Git", read(["git", "--version"]).strip(),
          "fs", read(["findmnt", "-no", "FSTYPE", "-T", scratch]).splitlines()[0], file=sys.stderr)
    results = csv.writer(sys.stdout, lineterminator="\n")
    results.writerow(("fixture", "path", "pair", "engine", "ns", "result_count", "result_receipt"))
    cases = [
        ("pack-source", "src/pack_catalog/relayout.rs"),
        ("codec-source", "src/blob_pack/codec.rs"),
        ("CI-note", "docs/internal/development/planning/subsystems/ci/PIPELINE_IMPACT.md"),
        ("untracked-nested-negative", "src/blob_pack/not-a-record"),
        ("shallow-control", "Cargo.toml"),
    ]
    with tempfile.TemporaryDirectory(dir=scratch, prefix="history-query-") as work:
        tmp = Path(work)
        source = tmp / "source.git"
        subprocess.run(["git", "clone", "--quiet", "--no-local", "--single-branch", "--bare",
                        "--no-tags", "-b", "develop", git_source, source], check=True)
        subprocess.run(["git", "-C", source, "update-ref", "refs/heads/develop", pin], check=True)
        assert read(["git", "-C", source, "rev-list", "--count", "--min-parents=2", pin]).strip() == "0"
        native = tmp / "native"
        read(command(prior, tmp, "git", "import", source, "--into", native))
        for name, path in cases:
            query = f'touches("{path}",ancestors(branch:develop))'
            git = ["git", "-C", source, "log", "--format=%ct%x09%s", "--first-parent", pin, "--", path]
            expected = sorted((int(line.split("\t", 1)[0]), line.split("\t", 1)[1])
                              for line in read(git).splitlines())
            hint = hashlib.sha256(json.dumps(expected, ensure_ascii=False).encode()).hexdigest()
            programs = {"Git": git,
                        "prior": command(prior, native, "query", query, "--limit", "1000"),
                        "candidate": command(after, native, "query", query, "--limit", "1000")}
            for key, step in programs.items():
                initial = read(step)
                if key != "Git":
                    assert native_pairs(json.loads(initial)["query"]) == expected, (name, key)
            if rounds == 0:
                results.writerow((name, path, "check", "all", "", len(expected), hint))
                continue
            for pair in range(1, rounds + 1):
                order = tuple(programs)
                rotation = (pair - 1) % len(order)
                order = order[rotation:] + order[:rotation]
                if pair % 2 == 0:
                    order = order[::-1]
                for name_engine in order:
                    start = time.perf_counter_ns()
                    stdout = read(programs[name_engine])
                    elapsed = time.perf_counter_ns() - start
                    if name_engine != "Git":
                        parsed = json.loads(stdout)["query"]
                        assert parsed["total"] == len(expected)
                        assert native_pairs(parsed) == expected
                    else:
                        actual = sorted((int(line.split("\t", 1)[0]), line.split("\t", 1)[1])
                                        for line in stdout.splitlines())
                        assert actual == expected
                    results.writerow((name, path, pair, name_engine, elapsed, len(expected), hint))
                    sys.stdout.flush()


if __name__ == "__main__":
    a = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "git_source"):
        a.add_argument(name, type=Path)
    a.add_argument("pin")
    a.add_argument("scratch", type=Path)
    a.add_argument("--rounds", type=int, default=6)
    a.add_argument("--check-only", action="store_true")
    args = a.parse_args()
    if not args.check_only and (args.rounds < 6 or args.rounds % 6):
        a.error("at least six balanced rotations required")
    main(args.before.resolve(), args.after.resolve(), args.git_source.resolve(), args.pin,
         args.scratch.resolve(), 0 if args.check_only else args.rounds)
