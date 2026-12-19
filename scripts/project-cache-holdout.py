#!/usr/bin/env python3
"""Measure explicit read-only Project-to-Project artifact reuse on a real C DAG."""
import argparse
import csv
import json
import os
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tempfile
import time


def cli(binary, root, *args):
    command = [binary, "--json", "--at", root, *args]
    result = subprocess.run(command, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{command!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def seed(binary, root, tool, archive, functions, changed):
    root.mkdir()
    cli(binary, root, "project", "init", root.name)
    tasks = ["schema=1", "name='independent-c-archive'", "isolated_jobs=4"]
    lanes = [f"lane{i}" for i in range(4)]
    for component in ("app", "library"):
        local = root / component
        local.mkdir()
        cli(binary, local, "init")
        selected = range(2) if component == "app" else range(2, 4)
        files = []
        for i in selected:
            lane = lanes[i]
            file = f"{lane}.c"
            full = f"{component}/{file}"
            generation = 211 if i in changed else 0
            (local / file).write_text(
                "\n".join(
                    f"unsigned f_{i}_{n}(unsigned x) {{ "
                    f"x = (x ^ {n+101+generation}u) * {13+2*i}u; "
                    f"return (x >> {(n%15)+1}) ^ (x + {n*7+3}u); }}"
                    for n in range(functions)
                ) + "\n"
            )
            files.append(file)
            tasks.extend((
                "[[tasks]]",
                f"name='{lane}'",
                "argv=" + json.dumps([tool, "-O2", "-g0", "-c", full, "-o", f"{lane}.o"]),
                f"inputs=['{full}']",
                f"outputs=['{lane}.o']",
                "deterministic_host_cache=true",
            ))
        cli(binary, local, "add", *files)
        cli(binary, local, "commit", "-m", "independent " + root.name,
            "--author-name", "Fixture", "--author-email", "fixture@example.test")
        cli(binary, root, "project", "component", "add", component,
            "--repo", local, "--mount", component)
    tasks.extend((
        "[[tasks]]",
        "name='archive'",
        "needs=" + json.dumps(lanes),
        "argv=" + json.dumps([archive, "crD", "result.a", *(f"{lane}.o" for lane in lanes)]),
        "inputs=['app/archive-policy']",
        "outputs=['result.a']",
        "deterministic_host_cache=true",
    ))
    app = root / "app"
    (app / "archive-policy").write_text("fixed format")
    (app / "unrelated").write_text(root.name)
    (app / "pipeline.toml").write_text("\n".join(tasks) + "\n")
    cli(binary, app, "add", "pipeline.toml", "archive-policy", "unrelated")
    cli(binary, app, "commit", "-m", "isolated pipeline " + root.name,
        "--author-name", "Fixture", "--author-email", "fixture@example.test")
    return cli(binary, root, "project", "snapshot", "create")["snapshot"]["id"]


def run(binary, root, snapshot, donor=None):
    args = ("pipeline","run","pipeline.toml","--snapshot",snapshot,"--component","app",
            "--trusted-host","--host-cache-scope","gnu-c-dd-v1")
    if donor is not None:
        args += ("--host-cache-from-project", donor)
    return cli(binary, root, *args)["run"]


def cpu_ms():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return (usage.ru_utime + usage.ru_stime) * 1e3


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--functions", type=int, default=700)
    args = parser.parse_args()
    binary = args.binary.resolve()
    cc, ar = (os.path.realpath(shutil.which(tool)) for tool in ("cc","ar"))
    report = csv.writer(sys.stdout)
    report.writerow(("family","round","mode","wall_ms","cpu_ms","hits","archive"))
    with tempfile.TemporaryDirectory(prefix="ravel-project-cache-", dir=args.scratch) as scratch:
        root = Path(scratch)
        donor = root / "donor"
        original = seed(binary, donor, cc, ar, args.functions, set())
        when = run(binary, donor, original)
        if not when["full_coverage"]:
            raise RuntimeError("donor did not execute freshly")
        for label, edits, hits in (("equivalent", set(), 5), ("edited", {1}, 3),
                                    ("disjoint", {0,1,2,3}, 0)):
            for n in range(args.rounds):
                outputs = {}
                for mode in ("fresh","donor")[::1 if n % 2 == 0 else -1]:
                    with tempfile.TemporaryDirectory(prefix=f"{label}-{mode}-", dir=root) as td:
                        into = Path(td) / f"{label}-{mode}"
                        snapshot = seed(binary, into, cc, ar, args.functions, edits)
                        cpu = cpu_ms()
                        started = time.perf_counter_ns()
                        receipt = run(binary, into, snapshot, donor if mode == "donor" else None)
                        elapsed = (time.perf_counter_ns() - started) / 1e6
                        cpu = cpu_ms() - cpu
                        replay = receipt.get("task_replays", [])
                        expected = hits if mode == "donor" else 0
                        if (len(replay) != expected or receipt["full_coverage"] != (expected == 0)
                            or any(x["producer"] != when["id"] or not x.get("producer_project") for x in replay)):
                            raise RuntimeError(f"{label}: mismatched evidence {receipt}")
                        rows = cli(binary, into, "pipeline", "artifacts", receipt["id"], "--project")["artifacts"]
                        outputs[mode] = {row["task"]: row["artifact"]["id"] for row in rows}
                        report.writerow((label,n+1,mode,f"{elapsed:.3f}",f"{cpu:.3f}",len(replay),
                                         outputs[mode]["archive"]))
                if len(outputs["fresh"]) != 5 or outputs["fresh"] != outputs["donor"]:
                    raise RuntimeError(f"{label}: paired artifact IDs differ")
                sys.stdout.flush()


if __name__ == "__main__":
    main()
