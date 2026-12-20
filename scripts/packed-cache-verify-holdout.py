#!/usr/bin/env python3
"""Verify identical retained graphs using the incumbent and candidate pack readers."""
import argparse
import json
from pathlib import Path
import resource
import subprocess
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("native", type=Path)
    p.add_argument("budget", type=int)
    p.add_argument("--pairs", type=int, default=1)
    args = p.parse_args()
    if args.pairs < 1 or args.budget < 1:
        p.error("pairs and budget must be positive")
    versions = (("baseline", args.baseline.resolve()), ("candidate", args.candidate.resolve()))
    repo = args.native.resolve()
    expected = None
    for pair in range(args.pairs):
        for mode, program in versions[::1 if pair % 2 == 0 else -1]:
            cmd = [program, "--json", "--at", repo, "verify", "--deep",
                   "--object-budget", str(args.budget)]
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            start = time.monotonic_ns()
            result = subprocess.run(cmd, capture_output=True, check=True)
            duration = (time.monotonic_ns() - start) / 1e9
            after = resource.getrusage(resource.RUSAGE_CHILDREN)
            proof = json.loads(result.stdout)
            if expected is not None and proof != expected:
                raise RuntimeError("the two readers verified different retained graphs")
            expected = proof
            print(json.dumps({
                "pair": pair + 1, "mode": mode, "wall_s": round(duration, 3),
                "cpu_s": round(after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime, 3),
                "typed_objects": sum(proof["verification"]["objects"].values()),
            }), flush=True)


if __name__ == "__main__":
    main()
