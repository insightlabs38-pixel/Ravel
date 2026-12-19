#!/usr/bin/env python3
"""Compare exact native verify receipts with Pins from published Project history."""
import argparse
import csv
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

tools = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed, digest = (tools[name] for name in ("argv", "execute", "timed", "digest"))
parser = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "ripgrep_bare", "scratch"):
    parser.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
a = parser.parse_args()
head = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
commits = subprocess.check_output(
    ["git", "-C", a.ripgrep_bare, "rev-list", "--first-parent", "--max-count=128",
     "compat-holdout"], text=True,
).splitlines()
assert len(commits) == 128 and commits[0] == head and digest(a.baseline) != digest(a.candidate)
report = csv.writer(sys.stdout, lineterminator="\n")
report.writerow(("case", "pins", "mode", "round", "arm", "ns", "cpu_s", "rss_kib"))
for case, history in (("none", []), ("repeated", [commits[(i//7)%2] for i in range(384)]),
                      ("distinct", commits)):
    with tempfile.TemporaryDirectory(prefix="ravel-pin-proof-", dir=a.scratch) as temp:
        top = Path(temp)
        native, project = top / "native", top / "project"
        project.mkdir()
        def old(at, *command):
            return execute(argv(a.baseline, at, *command))
        old(top, "git", "import", a.ripgrep_bare, "--branch", "compat-holdout", "--into", native)
        old(project, "project", "init", "retained-exact-pins")
        old(project, "project", "component", "add", "app", "--repo", native, "--mount", "app")
        pins = {oid: old(native, "git", "map", oid)["native"] for oid in set(history)}
        for oid in history:
            old(project, "project", "snapshot", "create", "--pin", f"app=commit:{pins[oid]}")
        for view, flags in (("quick", ()), ("deep", ("--deep",))):
            command = ("verify", *flags)
            expected = old(native, *command)
            assert expected["verification"]["project_pins"] == len(history)
            for index in range(8):
                pair = (("old", a.baseline), ("new", a.candidate))
                for label, exe in (pair if index%2 == 0 else pair[::-1]):
                    value, elapsed, cpu, rss = timed(argv(exe, native, *command))
                    assert value == expected
                    report.writerow((case, len(history), view, index, label, elapsed, cpu, rss))
                    sys.stdout.flush()
