#!/usr/bin/env python3
"""Compare ordinary serial CI and isolated fan-out/fan-in on real C builds."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def cli(binary, root, *args):
    argv = [binary, "--json", "--at", root, *args]
    result = subprocess.run(argv, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{argv!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def seed(binary, root, jobs, functions, control_bytes):
    root.mkdir()
    cli(binary, root, "init")
    tasks = ["schema=1", "name='deterministic-native-archive'"]
    if jobs:
        tasks.append(f"isolated_jobs={jobs}")
    files = ["pipeline.toml"]
    lanes = [f"lane{i}" for i in range(4)]
    for index, lane in enumerate(lanes):
        file = lane + ".c"
        files.append(file)
        (root / file).write_text(
            "#include <stdint.h>\n"
            + "\n".join(
                f"uint32_t f_{index}_{n}(uint32_t x) {{ "
                f"x = (x ^ {n+101}u) * {13+2*index}u; "
                f"return (x >> {(n%15)+1}) ^ (x + {n*7+3}u); }}"
                for n in range(functions)
            )
            + "\n"
        )
        tasks.extend(
            (
                "[[tasks]]",
                f"name='{lane}'",
                "argv=" + json.dumps(["/usr/bin/cc", "-O2", "-g0", "-c", file, "-o", lane+".o"]),
                "outputs=" + json.dumps([lane + ".o"]),
            )
        )
    tasks.extend(
        (
            "[[tasks]]",
            "name='archive'",
            "needs=" + json.dumps(lanes),
            "argv=" + json.dumps(["/usr/bin/ar", "crD", "result.a", *(lane + ".o" for lane in lanes)]),
            "outputs=['result.a']",
        )
    )
    (root / "pipeline.toml").write_text("\n".join(tasks) + "\n")
    if control_bytes:
        files.append("unused-source-data")
        (root / files[-1]).write_bytes(hashlib.shake_256(b"checkout control").digest(control_bytes))
    cli(binary, root, "add", *files)
    cli(binary, root, "commit", "-m", "deterministic build fixture", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")


def compare(binary, scratch, rounds, jobs):
    writer = csv.writer(sys.stdout)
    writer.writerow(("family", "round", "mode", "milliseconds", "artifact"))
    with tempfile.TemporaryDirectory(prefix="ravel-parallel-dag-", dir=scratch) as tmp:
        root = Path(tmp)
        for family, funcs, size in (("native-compile", 2800, 0), ("checkout-control", 72, 24 << 20)):
            mode_names = ["serial", "isolated"]
            for mode in mode_names:
                seed(binary, root / f"{family}-{mode}", jobs if mode == "isolated" else None, funcs, size)
            expected = None
            for index in range(rounds):
                for mode in mode_names[::1 if index % 2 == 0 else -1]:
                    work = root / f"{family}-{mode}"
                    start = time.perf_counter_ns()
                    run = cli(binary, work, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
                    elapsed = (time.perf_counter_ns() - start) / 1e6
                    if run["state"] != "succeeded" or not run["full_coverage"]:
                        raise RuntimeError("the benchmark did not execute the complete DAG")
                    observed = cli(binary, work, "pipeline", "artifacts", run["id"])["artifacts"]
                    exact = {row["task"]: row["artifact"]["id"] for row in observed}
                    if len(exact) != 5 or (expected is not None and exact != expected):
                        raise RuntimeError(f"{family}: compiled outputs differed")
                    expected = exact
                    with tempfile.TemporaryDirectory(prefix="ravel-output-", dir=root) as export:
                        into = Path(export) / "archive"
                        cli(binary, work, "pipeline", "export-artifact", exact["archive"], "--into", into)
                        members = subprocess.check_output(["/usr/bin/ar", "t", into / "result.a"])
                        if members.splitlines() != [f"lane{i}.o".encode() for i in range(4)]:
                            raise RuntimeError("archive members did not match all four verified inputs")
                    writer.writerow((family, index + 1, mode, f"{elapsed:.3f}", exact["archive"]))
                    sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 2 or not 2 <= args.jobs <= 8:
        parser.error("use at least two alternating rounds and 2–8 jobs")
    compare(args.binary.resolve(), args.scratch.resolve(), args.rounds, args.jobs)


if __name__ == "__main__":
    main()
