#!/usr/bin/env python3
"""Compare ordinary serial CI and isolated fan-out/fan-in on real C builds."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import resource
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


def seed(binary, root, jobs, functions, control_bytes, cache=False):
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
        if cache:
            tasks.extend(("inputs=" + json.dumps([file]), "deterministic_host_cache=true"))
    tasks.extend(
        (
            "[[tasks]]",
            "name='archive'",
            "needs=" + json.dumps(lanes),
            "argv=" + json.dumps(["/usr/bin/ar", "crD", "result.a", *(lane + ".o" for lane in lanes)]),
            "outputs=['result.a']",
        )
    )
    if cache:
        tasks.extend(("inputs=['archive-policy']", "deterministic_host_cache=true"))
        files.append("archive-policy")
        (root / "archive-policy").write_text("deterministic archive fixture")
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


def cache_compare(binary, scratch, rounds, jobs):
    writer = csv.writer(sys.stdout)
    writer.writerow(("family", "round", "mode", "wall_ms", "cpu_ms", "replayed_tasks", "artifact"))
    scope = "local-gnu-cc-held-fixed"
    def cpu_ms():
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
        return (usage.ru_utime + usage.ru_stime) * 1e3

    with tempfile.TemporaryDirectory(prefix="ravel-host-action-cache-", dir=scratch) as temp:
        root = Path(temp) / "project"
        seed(binary, root, jobs, 1200, 0, cache=True)
        warm_args = ["pipeline","run","pipeline.toml","--trusted-host","--host-cache-scope",scope]
        seed_run = cli(binary, root, *warm_args)["run"]
        if not seed_run["full_coverage"]:
            raise RuntimeError("the initial cache fill did not execute every task")
        for index in range(rounds + 1):
            if index:
                lane = f"lane{(index-1)%4}.c"
                with (root/lane).open("a") as file:
                    file.write(f"\nuint32_t heldout_edit_{index}(uint32_t x) {{ return x + {index}u; }}\n")
                cli(binary, root, "add", lane)
                cli(binary, root, "commit", "-m", "one component edit", "--author-name", "Fixture",
                    "--author-email", "fixture@example.test")
            reference = None
            for mode in ["fresh", "cached"][::1 if index % 2 == 0 else -1]:
                args = warm_args if mode == "cached" else warm_args[:-2]
                logical_cpu = cpu_ms()
                start = time.perf_counter_ns()
                result = cli(binary, root, *args)["run"]
                elapsed = (time.perf_counter_ns() - start) / 1e6
                cpu = cpu_ms() - logical_cpu
                replays = result.get("task_replays", [])
                expected_replays = (3 if index else 5) if mode == "cached" else 0
                if len(replays) != expected_replays or result["full_coverage"] == bool(expected_replays):
                    raise RuntimeError(f"unexpected task reuse/coverage on {mode} round {index}: {result}")
                entries = cli(binary, root, "pipeline", "artifacts", result["id"])["artifacts"]
                exact = {entry["task"]:entry["artifact"]["id"] for entry in entries}
                if len(exact) != 5 or (reference is not None and reference != exact):
                    raise RuntimeError("cached and fresh artifacts differ after an exact edit")
                reference = exact
                writer.writerow(("single-edit" if index else "unchanged", index, mode,
                                 f"{elapsed:.3f}", f"{cpu:.3f}", len(replays), exact["archive"]))
                sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--cache", action="store_true", help="time held-out edits with per-task reuse")
    args = parser.parse_args()
    if args.rounds < 2 or not 2 <= args.jobs <= 8:
        parser.error("use at least two alternating rounds and 2–8 jobs")
    benchmark = cache_compare if args.cache else compare
    benchmark(args.binary.resolve(), args.scratch.resolve(), args.rounds, args.jobs)


if __name__ == "__main__":
    main()
