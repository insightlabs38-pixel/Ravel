#!/usr/bin/env python3
"""Exercise exact native lock/recovery cases repeatedly; no failed run is retried."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import tempfile
import sys
from threading import Barrier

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


def cli(binary, *argv):
    result = subprocess.run([binary, "--json", *argv],
                            capture_output=True, text=True, timeout=15)
    if result.returncode:
        raise RuntimeError(f"{argv}: exit {result.returncode}: {result.stderr.strip()}")
    return json.loads(result.stdout)


def independent_processes(binary, rounds):
    """Cold Project opens followed by concurrent commits and identity reads."""
    failures = []
    for i in range(1, rounds + 1):
        with tempfile.TemporaryDirectory(prefix="ravel-native-process-contention-") as temp:
            root = Path(temp)
            project = root / "project"
            project.mkdir()
            cli(binary, "--at", project, "project", "init", "parallel")
            components = {}
            for j in range(4):
                name = f"owner{j}"
                path = root / name
                path.mkdir()
                cli(binary, "--at", path, "init")
                components[name] = path
            barrier = Barrier(len(components) + 2)

            def writer(name, path):
                barrier.wait(timeout=10)
                cli(binary, "--at", project, "project", "component", "add", name,
                    "--repo", path, "--mount", name)

            def reader():
                barrier.wait(timeout=10)
                shown = cli(binary, "--at", project, "project", "show")
                names = [c["name"] for c in shown["manifest"].get("components", [])]
                if len(set(names)) != len(names) or not set(names).issubset(components):
                    raise ValueError(f"reader saw invalid membership: {names}")

            with ThreadPoolExecutor(max_workers=len(components) + 2) as pool:
                tasks = [pool.submit(writer, name, path) for name, path in components.items()]
                tasks.extend(pool.submit(reader) for _ in range(2))
                for task in tasks:
                    try:
                        task.result()
                    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
                        failures.append((i, str(error)))
            shown = cli(binary, "--at", project, "project", "show")
            names = [c["name"] for c in shown["manifest"].get("components", [])]
            if sorted(names) != sorted(components):
                failures.append((i, f"lost or duplicate membership: {names}"))
    return failures


def competing_ref_processes(binary, rounds):
    """Two cold processes race an absent-ref CAS with independent exact tips."""
    failures = []
    for iteration in range(1, rounds + 1):
        with tempfile.TemporaryDirectory(prefix="ravel-native-ref-process-") as raw:
            repo = Path(raw)
            cli(binary, "--at", repo, "init")
            file = repo / "source.txt"
            pins = []
            for n in range(2):
                file.write_text(f"exact fixture version {n}\n", encoding="utf-8")
                cli(binary, "--at", repo, "add", file.name)
                created = cli(binary, "--at", repo, "commit", "-m", f"fixture {n}",
                              "--author-name", "Fixture", "--author-email", "fixture@example.test")
                pins.append(created["commit"])
            barrier = Barrier(2)

            def publish(pin):
                barrier.wait(timeout=10)
                out = subprocess.run(
                    [binary, "--json", "--at", repo, "branch", "cold-race", "--from", f"commit:{pin}"],
                    capture_output=True, text=True, timeout=15,
                )
                if out.returncode == 0:
                    return ("applied", json.loads(out.stdout)["tip"])
                error = json.loads(out.stderr)
                if "branch already exists" in error["message"]:
                    return ("stale", pin)
                return ("failure", error["message"])

            try:
                with ThreadPoolExecutor(max_workers=2) as pool:
                    outcomes = list(pool.map(publish, pins))
                if sorted(state for state, _ in outcomes) != ["applied", "stale"]:
                    failures.append((iteration, outcomes))
                    continue
                winner, = [tip for state, tip in outcomes if state == "applied"]
                seen = cli(binary, "--at", repo, "show", "cold-race")["id"]
                if seen != winner or winner not in pins:
                    failures.append((iteration, f"incorrect visible tip {seen} for {winner}"))
            except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
                failures.append((iteration, str(error)))
    return failures


def make_executable(root):
    subprocess.run(["cargo", "+1.85.1", "build", "--locked", "--all-features", "--bin", "ravel"],
                   cwd=root, check=True, timeout=180)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "+1.85.1", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=root, text=True, timeout=30))
    return Path(metadata["target_directory"]) / "debug" / (
        "ravel.exe" if sys.platform == "win32" else "ravel"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=20)
    parser.add_argument("--process-rounds", type=int, default=0)
    parser.add_argument("--only-processes", type=Path,
                        help="validate the independent-process fixture with an already qualified binary")
    args = parser.parse_args()
    if not 1 <= args.iterations <= 100 or not 0 <= args.process_rounds <= 50:
        parser.error("iterations must be 1–100 and process rounds must be 0–50")
    if args.only_processes is not None:
        failures = independent_processes(args.only_processes.resolve(strict=True), args.process_rounds)
        refs = competing_ref_processes(args.only_processes.resolve(strict=True), args.process_rounds)
        print(json.dumps({"process_rounds": args.process_rounds, "process_failures": failures,
                          "ref_process_failures": refs}))
        return bool(failures or refs)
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
    if args.process_rounds:
        binary = make_executable(root)
        process_failures = independent_processes(binary, args.process_rounds)
        ref_process_failures = competing_ref_processes(binary, args.process_rounds)
    else:
        process_failures, ref_process_failures = [], []
    print(json.dumps({"revision": revision, "iterations": args.iterations,
                      "passed": passed, "failures": failures, "process_rounds": args.process_rounds,
                      "process_failures": process_failures,
                      "ref_process_failures": ref_process_failures}, sort_keys=True))
    return bool(failures or process_failures or ref_process_failures)


if __name__ == "__main__":
    raise SystemExit(main())
