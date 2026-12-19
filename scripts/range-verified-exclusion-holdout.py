#!/usr/bin/env python3
"""Measure matched bounded native ranges on repo and Project DAGs."""
import argparse
import csv
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed = (helpers[key] for key in ("argv", "execute", "timed"))
p = argparse.ArgumentParser(description=__doc__)
for arg in ("stock", "candidate", "ripgrep_bare", "scratch"):
    p.add_argument(arg, type=lambda path: Path(path).resolve(strict=True))
p.add_argument("--pairs", type=int, default=8)
a = p.parse_args()
assert a.pairs > 0
git = ["git", "--git-dir", str(a.ripgrep_bare)]
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
assert subprocess.check_output([*git, "rev-parse", "compat-holdout"]).decode().strip() == pin
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("domain", "case", "matches", "pair", "order", "variant", "wall_ns", "cpu_s"))

with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-query-exclusion-") as temp:
    top = Path(temp)
    source, project = top / "native", top / "project"
    project.mkdir()

    def stock(at, *cmd):
        return execute(argv(a.stock, at, *cmd))

    stock(top, "git", "import", str(a.ripgrep_bare), "--branch", "compat-holdout", "--into", source)
    git_refs = [subprocess.check_output([*git, "rev-parse", f"{pin}~{n}"]).decode().strip()
                for n in (0, 4, 20, 100, 240)]
    ids = [stock(source, "git", "map", item)["native"] for item in git_refs]
    stock(project, "project", "init", "interval")
    stock(project, "project", "component", "add", "src", "--repo", source, "--mount", "src")
    snapshots = []
    for i in range(641):
        new = stock(project, "project", "snapshot", "create", "--pin",
                    f"src=commit:{ids[(i // 11) % len(ids)]}")
        snapshots.append(new["snapshot"]["id"])
    stock(project, "project", "snapshot", "fork", "side", "--from", snapshots[127])
    side = []
    for i in range(31):
        new = stock(project, "project", "snapshot", "create", "--ref", "side",
                    "--pin", f"src=commit:{ids[i % 3]}")
        side.append(new["snapshot"]["id"])

    shape = [
        ("repo", source, ("query",), [
            ("equal", f"range({ids[0]},{ids[0]})"),
            ("recent", f"range({ids[1]},{ids[0]})"),
            ("wide", f"range({ids[-1]},{ids[0]})"),
            ("full-control", f"ancestors({ids[0]})"),
        ]),
        ("project", project, ("project", "snapshot", "query"), [
            ("equal", "range(main,main)"),
            ("recent", f"range({snapshots[-5]},main)"),
            ("divergent", "range(main,side)"),
            ("wide", f"range({snapshots[110]},main)"),
            ("full-control", "ancestors(main)"),
        ]),
    ]
    for domain, at, prefix, cases in shape:
        for name, query in cases:
            cmd = (*prefix, query, "--limit", "1000")
            exact = stock(at, *cmd)
            check = execute(argv(a.candidate, at, *cmd))
            assert exact == check, (domain, name)
            for pair in range(a.pairs):
                choices = (("stock", a.stock), ("candidate", a.candidate))
                if pair % 2:
                    choices = choices[::-1]
                for order, (variant, binary) in enumerate(choices):
                    receipt, elapsed, cpu, _rss = timed(argv(binary, at, *cmd))
                    assert receipt == exact
                    writer.writerow((domain, name, exact["query"]["total"], pair,
                                     order, variant, elapsed, cpu))
                    sys.stdout.flush()
