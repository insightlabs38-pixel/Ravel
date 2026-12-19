#!/usr/bin/env python3
"""Check recorded cache decisions and their overhead on a rotated real C DAG."""
import argparse
import csv
import hashlib
from pathlib import Path
import runpy
import shutil
import sys
import tempfile
import time

helpers = runpy.run_path(str(Path(__file__).with_name("project-cache-holdout.py")))
cli, seed, cpu_ms = (helpers[k] for k in ("cli", "seed", "cpu_ms"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six alternating pairs are required")
    old, new, scratch = (getattr(args, n).resolve() for n in ("baseline", "candidate", "scratch"))
    print("baseline", hashlib.sha256(old.read_bytes()).hexdigest(),
          "candidate", hashlib.sha256(new.read_bytes()).hexdigest(), file=sys.stderr)
    cc, ar = [Path(shutil.which(command)).resolve() for command in ("cc", "ar")]
    tasks = ("lane0", "lane1", "lane2", "lane3", "archive")
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("family", "pair", "variant", "wall_ms", "cpu_ms", "replays", "misses", "archive"))

    def run(exe, root, snapshot, additional=()):
        return cli(exe, root, "pipeline", "run", "pipeline.toml", "--snapshot", snapshot,
                   "--component", "app", "--trusted-host", "--host-cache-scope",
                   "file-scope-c-compiler-v1", *additional)["run"]

    with tempfile.TemporaryDirectory(dir=scratch, prefix="cache-observations-") as place:
        root = Path(place)
        donor = root / "donor"
        snapshot = seed(old, donor, str(cc), str(ar), 900, set())
        producer = run(old, donor, snapshot)
        assert producer["full_coverage"]
        secret, public = root / "secret", root / "public"
        cli(old, donor, "signature", "keygen", "--private", secret, "--public", public)
        paths = []
        origins = set()
        for task in tasks:
            capsule = root / (task + ".cap")
            proof = cli(old, donor, "signature", "pack-output", "--project", "--cache-action",
                        "--run", producer["id"], "--task", task, "--private", secret,
                        "--into", capsule)["capsule"]
            origins.add(proof["statement"]["scope"])
            paths.extend(["--host-cache-capsule", capsule])
        assert len(origins) == 1
        paths.extend(["--host-cache-capsule-key", public, "--host-cache-capsule-project", origins.pop()])
        shutil.rmtree(donor)
        secret.unlink()
        for family, edited, expected_misses in (
            ("equivalent", set(), set()),
            ("one-lane", {1}, {"lane1", "archive"}),
            ("all-edited", {0, 1, 2, 3}, set(tasks)),
        ):
            for pair in range(args.rounds):
                order = [("old", old), ("off", new), ("on", new)]
                offset = pair % len(order)
                order = order[offset:] + order[:offset]
                if pair % 2:
                    order.reverse()
                outputs = {}
                for variant, exe in order:
                    with tempfile.TemporaryDirectory(dir=root, prefix="recipient-") as item:
                        project = Path(item) / "work"
                        pin = seed(exe, project, str(cc), str(ar), 900, edited)
                        started = time.perf_counter_ns()
                        cpu = cpu_ms()
                        receipt = run(exe, project, pin, [*paths, "--host-cache-observe"] if variant == "on" else paths)
                        elapsed = (time.perf_counter_ns() - started) / 1e6
                        cpu = cpu_ms() - cpu
                        replayed = {entry["task"] for entry in receipt.get("task_replays", [])}
                        assert replayed == set(tasks) - expected_misses, receipt
                        assert receipt["full_coverage"] == (not replayed), receipt
                        misses = ""
                        if variant != "old":
                            report = cli(exe, project, "pipeline", "cache-report", receipt["id"],
                                         "--project")["isolated_cache"]
                            assert report["state"] == "succeeded"
                            assert {row["task"] for row in report["replays"]} == replayed
                            assert {row["task"] for row in report["misses"]} == (expected_misses if variant == "on" else set())
                            assert all(row["reason"] == "no_matching_evidence" for row in report["misses"])
                            misses = len(report["misses"])
                        artifacts = cli(exe, project, "pipeline", "artifacts", receipt["id"],
                                        "--project")["artifacts"]
                        outputs[variant] = {item["task"]: item["artifact"]["id"] for item in artifacts}
                        assert len(outputs[variant]) == 5
                        rows.writerow((family, pair + 1, variant, f"{elapsed:.3f}", f"{cpu:.3f}",
                                       len(replayed), misses, outputs[variant]["archive"]))
                assert outputs["old"] == outputs["off"] == outputs["on"]
                sys.stdout.flush()


if __name__ == "__main__":
    main()
