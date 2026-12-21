#!/usr/bin/env python3
"""Exercise exact native lock/recovery cases repeatedly; no failed run is retried."""
import argparse
import json
from pathlib import Path
import subprocess

CASES = {
    "project": "simultaneous_project_membership_changes_are_serialized_without_loss",
    "refs": "two_concurrent_writers_cannot_both_advance_the_same_tip",
    "ravel": "deployment_events::presence::tests::observes_independent_supervisors_and_releases_after_process_exit",
}


def binaries(root):
    exact = subprocess.check_output(
        ["cargo", "+1.85.1", "test", "--locked", "--all-features", "--no-run",
         "--test", "project", "--test", "refs", "--lib", "--message-format=json"],
        cwd=root, text=True, timeout=780,
    )
    result = {}
    for line in exact.splitlines():
        row = json.loads(line)
        if row.get("reason") != "compiler-artifact" or not row.get("executable"):
            continue
        target = row["target"]
        name = target["name"]
        if name in CASES and row["profile"]["test"] and set(target["kind"]) & {"lib", "test"}:
            result[name] = row["executable"]
    if set(result) != set(CASES):
        raise ValueError(f"unexpected test executables: {sorted(result)}")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=20)
    args = parser.parse_args()
    if not 1 <= args.iterations <= 100:
        parser.error("iterations must be between 1 and 100")
    root = Path(__file__).resolve().parent.parent
    tests = binaries(root)
    passed = {name: 0 for name in CASES}
    failures = []
    for i in range(1, args.iterations + 1):
        for name, case in CASES.items():
            try:
                run = subprocess.run(
                    [tests[name], "--exact", case, "--nocapture"],
                    cwd=root, capture_output=True, text=True, timeout=15,
                )
                if run.returncode == 0 and "1 passed;" in run.stdout:
                    passed[name] += 1
                else:
                    failures.append((i, case, run.returncode))
                    print(f"{case} iteration {i}: exit {run.returncode}\n{run.stdout}\n{run.stderr}", flush=True)
            except subprocess.TimeoutExpired as error:
                failures.append((i, case, "timeout"))
                print(f"{case} iteration {i}: timed out\n{error.stdout!r}\n{error.stderr!r}", flush=True)
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    print(json.dumps({"revision": revision, "iterations": args.iterations,
                      "passed": passed, "failures": failures}, sort_keys=True))
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
