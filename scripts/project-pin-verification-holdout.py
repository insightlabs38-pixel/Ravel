#!/usr/bin/env python3
"""Compare whole-Project verification with sparse and dense native pin sets."""
import argparse
import csv
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location(
    "project_fixture", Path(__file__).with_name("project-compact-holdout.py")
)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def bench(before, after, git, pin, scratch, rounds):
    old_digest, new_digest = fixture.digest(before), fixture.digest(after)
    if old_digest == new_digest:
        raise ValueError("refusing to compare the same binary")
    filesystem = subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch],
                                         text=True).splitlines()[0]
    print("filesystem", filesystem, "source", pin, "before", old_digest,
          "after", new_digest, file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("pins", "depth", "pair", "variant", "wall_ns", "cpu_s",
                  "rss_kib", "snapshots", "commits", "trees", "blobs"))
    with tempfile.TemporaryDirectory(prefix="project-pin-verify-", dir=scratch) as tmp:
        root = Path(tmp)
        app, _lib, project = fixture.setup(before, git, pin, None, root, "history")
        for profile in ("sparse", "dense"):
            if profile == "dense":
                log = fixture.cli(before, app, "log", "--from", "branch:develop",
                                  "--limit", "120")["commits"]
                # Pin actual historic first-parent revisions, without rewriting history.
                for row in reversed(log):
                    fixture.cli(before, project, "project", "snapshot", "create",
                                "--pin", "app=commit:" + row["id"])
            for depth in ("shallow", "deep"):
                opts = ("--deep",) if depth == "deep" else ()
                exact = fixture.cli(before, project, "project", "doctor", "--all-refs",
                                    *opts)["verification"]
                if (profile == "dense") != (exact["snapshots"] >= 100):
                    raise ValueError("fixture did not produce requested pin density")
                for pair in range(1, rounds + 1):
                    versions = [("before", before), ("after", after)]
                    if pair % 2 == 0:
                        versions.reverse()
                    for variant, tool in versions:
                        result, wall, cpu, rss = fixture.timed(fixture.command(
                            tool, project, "project", "doctor", "--all-refs", *opts))
                        if result["verification"] != exact:
                            raise ValueError("verification receipt differs")
                        n = exact["objects"]
                        out.writerow((profile, depth, pair, variant, wall, f"{cpu:.6f}", rss,
                                      exact["snapshots"], n["commits"], n["trees"], n["blobs"]))
                        sys.stdout.flush()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ("before", "after", "git"):
        parser.add_argument(label, type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=10)
    args = parser.parse_args()
    if args.rounds < 4:
        parser.error("at least four alternating pairs required")
    bench(args.before.resolve(), args.after.resolve(), args.git.resolve(),
          args.pin, args.scratch.resolve(), args.rounds)
