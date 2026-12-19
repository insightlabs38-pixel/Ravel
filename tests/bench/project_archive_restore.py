#!/usr/bin/env python3
"""A/B restore of an actual named-ref Project archive into new independent roots."""
import argparse
import csv
import json
import pathlib
import statistics
import subprocess
import sys
import tempfile
import time


def run(binary, at, *args):
    proc = subprocess.run(
        [str(binary), "--json", "--at", str(at), *map(str, args)],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False, timeout=120,
    )
    if proc.returncode:
        raise RuntimeError(f"{args}: {proc.stderr.decode(errors='replace')}")
    return json.loads(proc.stdout)


def fixture(root, binary, snapshots, components):
    project = root / "project"
    project.mkdir()
    run(binary, project, "project", "init", "restore-bench")
    for n in range(components):
        name = f"component-{n:02d}"
        repo = root / name
        repo.mkdir()
        run(binary, repo, "init")
        (repo / "data").write_text(f"immutable content for {name}\n")
        run(binary, repo, "add", "data")
        run(binary, repo, "commit", "-m", "first", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
        run(binary, project, "project", "component", "add", name, "--repo", repo,
            "--mount", f"src/{name}")
    for n in range(snapshots):
        tip = run(binary, project, "project", "snapshot", "create")["snapshot"]["id"]
        if n == snapshots // 2:
            run(binary, project, "project", "snapshot", "fork", "retained", "--from", tip)
    archive = root / "fixture.ravel"
    expected = run(binary, project, "project", "bundle-refs", "--into", archive)["exchange"]
    return archive, expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=pathlib.Path, required=True)
    parser.add_argument("--candidate", type=pathlib.Path, required=True)
    parser.add_argument("--scratch", type=pathlib.Path)
    parser.add_argument("--rounds", type=int, default=6, choices=range(2, 13))
    parser.add_argument("--snapshots", type=int, default=160, choices=range(2, 401))
    parser.add_argument("--components", type=int, default=8, choices=range(1, 17))
    args = parser.parse_args()
    baseline, candidate = args.baseline.resolve(strict=True), args.candidate.resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=args.scratch) as scratch:
        root = pathlib.Path(scratch)
        archive, expected = fixture(root, baseline, args.snapshots, args.components)
        exact_counts = (expected["snapshots"], expected["repositories"])
        if exact_counts != (args.snapshots, args.components) or len(expected["refs"]) != 2:
            raise RuntimeError(f"Unexpected fixture: {expected}")
        out = csv.writer(sys.stdout)
        out.writerow(["round", "snapshots", "repositories", "baseline_us", "candidate_us"])
        samples = []
        for n in range(args.rounds):
            order = [("baseline", baseline), ("candidate", candidate)]
            if n % 2:
                order.reverse()
            row = {}
            for name, binary in order:
                target = root / f"{name}-{n}"
                t0 = time.perf_counter_ns()
                receipt = run(binary, root, "project", "restore-refs", archive, "--into", target)
                row[name] = (time.perf_counter_ns() - t0) // 1000
                checked = run(binary, target, "project", "doctor", "--all-refs", "--deep")
                if receipt["exchange"] != expected or checked["verification"]["refs"] != expected["refs"]:
                    raise RuntimeError(f"Restore mismatch: {name}, round {n}")
            samples.append((row["baseline"], row["candidate"]))
            out.writerow([n, *exact_counts, *samples[-1]])
            sys.stdout.flush()
        print("Median µs (" + ", ".join(str(statistics.median(c)) for c in zip(*samples)) + ")",
              file=sys.stderr)


if __name__ == "__main__":
    main()
