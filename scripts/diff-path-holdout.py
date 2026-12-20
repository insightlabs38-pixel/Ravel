#!/usr/bin/env python3
"""Compare scoped native diffs to filtered complete receipts on three fixtures."""
import argparse
import csv
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time

helpers = runpy.run_path(str(Path(__file__).with_name("status-holdout.py")))
generate, run = helpers["generate"], helpers["run"]
parser = argparse.ArgumentParser(description=__doc__)
for key in ("before", "after", "source", "scratch"):
    parser.add_argument(key, type=lambda s: Path(s).resolve(strict=True))
parser.add_argument("revision")
parser.add_argument("--rounds", type=int, default=9)
parser.add_argument("--dense-wide", action="store_true")
args = parser.parse_args()
if not 3 <= args.rounds <= 24:
    parser.error("rounds must be in 3..24")
csvout = csv.writer(sys.stdout, lineterminator="\n")
csvout.writerow(("family", "operation", "round", "position", "mode", "wall_ns", "cpu_ns", "rss_kib", "rows"))

def meter(command):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        began = time.perf_counter_ns()
        process = subprocess.Popen(command, stdout=out, stderr=err)
        _, status, usage = os.wait4(process.pid, 0)
        wall = time.perf_counter_ns() - began
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode:
            err.seek(0)
            raise RuntimeError(err.read().decode(errors="replace"))
        out.seek(0)
        return out.read(), wall, round(1e9*(usage.ru_utime+usage.ru_stime)), usage.ru_maxrss

def experiment(family, operation, at, scope, *flags):
    command = ("--json", "--at", at, "diff", *flags)
    original = run(args.before, *command)
    def included(path):
        return path is not None and (path == scope or path.startswith(scope + "/"))
    target = [row for row in json.loads(original)["paths"]
              if included(row["path"]) or included(row["prior_path"])]
    assert 0 < len(target) < len(json.loads(original)["paths"]), (family, operation)
    modes = (
        ("before_full", args.before, command),
        ("after_full", args.after, command),
        ("scoped", args.after, (*command, "--path", scope)),
    )
    for i in range(args.rounds):
        order = modes[i % 3:] + modes[:i % 3]
        if (i // 3) % 2:
            order = order[::-1]
        for pos, (mode, exe, argv) in enumerate(order):
            report, wall, cpu, mem = meter([exe, *argv])
            rows = json.loads(report)["paths"]
            if mode == "scoped":
                assert rows == target, (family, operation)
            else:
                assert report == original, (family, operation)
            csvout.writerow((family, operation, i+1, pos+1, mode, wall, cpu, mem, len(rows)))
        sys.stdout.flush()

with tempfile.TemporaryDirectory(prefix="ravel-diff-scope-", dir=args.scratch) as temp:
    for family, scope in (("source", "src"), ("wide", "group-00"), ("large", "group-00")):
        box = Path(temp) / family
        native, git = box / "repo", box / "input"
        git.mkdir(parents=True)
        files = generate(git, family, args.source, args.revision)
        run(args.before, "git", "import", git, "--into", native)
        def call(*argv):
            return json.loads(run(args.before, "--json", "--at", native, *argv))
        old = call("log", "--limit", "1")["commits"][0]["id"]
        changed = {}
        for original in files:
            name = original.relative_to(git)
            output = native / name
            output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(original, output)
            key=name.as_posix() if args.dense_wide and family=="wide" else name.parts[0]
            if key not in changed:
                with output.open("ab") as payload:
                    payload.write(b"\nexplicit diff scope holdout\n")
                changed[key] = name
        assert any(x.parts[0] == scope for x in changed.values()) and len(changed)>1
        experiment(family, "working", native, scope)
        call("add", *changed.values())
        experiment(family, "staged", native, scope, "--staged", "--stat")
        new = call("commit", "-m", "after", "--author-name", "Fixture", "--author-email",
                   "fixture@example.invalid")["commit"]
        experiment(family, "committed", native, scope, "--from", old, "--to", new, "--stat")
        shutil.rmtree(box)
