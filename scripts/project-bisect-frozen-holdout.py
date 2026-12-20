#!/usr/bin/env python3
"""Exercise bounded Project bisect over small and wide native Snapshot intervals."""
import argparse
import csv
import json
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
for key in ("stock", "candidate", "ripgrep_bare", "scratch"):
    p.add_argument(key, type=lambda s: Path(s).resolve(strict=True))
p.add_argument("--rounds", type=int, default=6)
p.add_argument("--late-window", type=int, help="begin at this many Snapshots from the tip")
a = p.parse_args()
if a.late_window is not None and not 4 <= a.late_window <= 320:
    p.error("--late-window must be 4–320")
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", str(a.ripgrep_bare)]
assert subprocess.check_output([*git, "rev-parse", "compat-holdout"]).decode().strip() == pin

def call(binary, root, *argv, expected=0):
    result = subprocess.run([binary, "--json", "--at", root, *map(str, argv)], capture_output=True)
    assert result.returncode == expected, (argv, result.returncode, result.stdout, result.stderr)
    return json.loads(result.stdout)

def child_cpu():
    row = resource.getrusage(resource.RUSAGE_CHILDREN)
    return row.ru_utime + row.ru_stime

pipeline = """schema = 1
name = 'project-probe'
[[tasks]]
name = 'check'
argv = ['/bin/sh','-ec','cmp app/build-recipe.toml qa/expected.toml']
inputs = ['app/build-recipe.toml','qa/expected.toml']
"""
assets = {k: subprocess.check_output([*git, "show", f"{pin}:{k}"])
          for k in ("Cargo.toml", "README.md")}
assert assets["Cargo.toml"] != assets["README.md"]

def fixture(top, count):
    app, qa, project = [top / name for name in ("app", "qa", "project")]
    for path in (app, qa, project):
        path.mkdir(parents=True)
    def command(root, *argv, expected=0):
        return call(a.stock, root, *argv, expected=expected)
    def commit(root, files, message):
        command(root, "add", *files)
        command(root, "commit", "-m", message, "--author-name", "Fixture",
                "--author-email", "fixture@example.invalid")
    command(app, "init")
    command(qa, "init")
    (app / "pipeline.toml").write_text(pipeline)
    (app / "build-recipe.toml").write_bytes(assets["Cargo.toml"])
    (qa / "expected.toml").write_bytes(assets["Cargo.toml"])
    (qa / "donor.md").write_bytes(assets["README.md"])
    commit(app, ("pipeline.toml", "build-recipe.toml"), "Healthy binary fixture")
    commit(qa, ("expected.toml", "donor.md"), "Exact baseline")
    command(project, "project", "init", "ravel-bisect")
    for path in (app, qa):
        command(project, "project", "component", "add", path.name, "--repo", path,
                "--mount", path.name)
    ids = []
    start = max(0, count - (a.late_window or count))
    first_bad = start + (count - start) * 5 // 8
    for i in range(count):
        if i == first_bad:
            (app / "build-recipe.toml").write_bytes(assets["Cargo.toml"] + b"\n# changed\n")
            commit(app, ("build-recipe.toml",), "Controlled regression")
        selectors = ("--pin", "app=@") if i == first_bad else ()
        reply = command(project, "project", "snapshot", "create", *selectors)
        ids.append(reply["snapshot"]["id"])
    def observe(id, good):
        run = command(project, "pipeline", "run", "pipeline.toml", "--snapshot", id,
                      "--component", "app", "--trusted-host", expected=0 if good else 1)["run"]
        return run["id"]
    endpoint_evidence = (observe(ids[start], True), observe(ids[-1], False))
    return project, app, ids, start, first_bad, endpoint_evidence

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("snapshots", "pair", "order", "variant", "probes", "wall_ns", "cpu_s"))
with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-frozen-project-") as tmp:
    for count in (8, 320):
        project, app, ids, start, bad_at, evidence = fixture(Path(tmp) / str(count), count)
        healthy = ids[bad_at - 1]
        bad = ids[bad_at]
        run_flags = [field for id in evidence for field in ("--run", id)]
        observe = ("project", "bisect", "--good", ids[start], "--bad", "main",
                   "--task", "check", *run_flags)
        baseline = call(a.stock, project, *observe)
        assert baseline == call(a.candidate, project, *observe)
        assert baseline["bisect"]["status"] == "probe_needed"
        probe = (*observe, "--probe", "trusted-host", "--component", "app",
                 "--pipeline", "pipeline.toml", "--probe-budget", "12")
        expected = None
        for pair in range(a.rounds):
            choices = (("stock", a.stock), ("candidate", a.candidate))
            for order, (variant, binary) in enumerate(choices if pair % 2 == 0 else choices[::-1]):
                t, cpu = time.monotonic_ns(), child_cpu()
                receipt = call(binary, project, *probe)
                elapsed, consumed = time.monotonic_ns() - t, child_cpu() - cpu
                assert receipt["bisect"]["status"] == "adjacent_observed_boundary", receipt
                assert receipt["bisect"]["latest_good"] == healthy
                assert receipt["bisect"]["earliest_bad"] == bad
                assert receipt["probes"]["stop"] == "no_next_probe"
                runs = receipt["probes"]["runs"]
                assert len(set(runs)) == len(runs) and 1 <= len(runs) <= 12
                assert not set(runs).intersection(evidence)
                report = receipt["bisect"]
                for row in report["observations"]:
                    for key in ("passed", "failed", "inconclusive"):
                        row[key] = [f"probe-{runs.index(id)}" if id in runs else id for id in row[key]]
                if expected is None:
                    expected = report
                assert report == expected
                assert (app / "build-recipe.toml").read_bytes() == assets["Cargo.toml"] + b"\n# changed\n"
                writer.writerow((count, pair, order, variant, len(runs), elapsed, consumed))
                sys.stdout.flush()
