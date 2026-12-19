#!/usr/bin/env python3
"""Alternate fresh versus an explicit portable isolated action on a real C Project DAG."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time

from_here = runpy.run_path(str(Path(__file__).with_name("project-cache-holdout.py")))
cli, seed, cpu_ms = (from_here[k] for k in ("cli", "seed", "cpu_ms"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--functions", type=int, default=900)
    parser.add_argument("--all-actions", action="store_true")
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six rotated pairs required")
    binary, scratch = args.binary.resolve(), args.scratch.resolve()
    cc, ar = [Path(shutil.which(command)).resolve() for command in ("cc", "ar")]
    print("binary", hashlib.sha256(binary.read_bytes()).hexdigest(),
          "compiler", subprocess.check_output([cc, "--version"], text=True).splitlines()[0],
          "archiver", subprocess.check_output([ar, "--version"], text=True).splitlines()[0],
          "filesystem", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch],
                                                text=True).splitlines()[0],
          file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "pair", "variant", "elapsed_ms", "cpu_ms", "hits", "archive", "proof"))

    def run(project, snapshot, extras):
        return cli(binary, project, "pipeline", "run", "pipeline.toml", "--snapshot", snapshot,
                   "--component", "app", "--trusted-host", "--host-cache-scope",
                   "file-scope-c-compiler-v1", *extras)["run"]

    with tempfile.TemporaryDirectory(dir=scratch, prefix="capsule-c-dag-") as temp:
        root = Path(temp)
        donor = root / "donor"
        snapshot = seed(binary, donor, str(cc), str(ar), args.functions, set())
        original = run(donor, snapshot, ())
        assert original["full_coverage"]
        # The Project identity is read from the explicitly checked signed
        # statement rather than inferred from a path or a runtime database.
        private, public = (root / name for name in ("fixture.seed", "fixture.pub"))
        cli(binary, donor, "signature", "keygen", "--private", private, "--public", public)
        tasks = ("lane0", "lane1", "lane2", "lane3", "archive") if args.all_actions else ("lane3",)
        imported = {}
        caps = []
        start = time.perf_counter_ns()
        for task in tasks:
            capsule = root / f"{task}.action"
            received = cli(binary, donor, "signature", "pack-output", "--project", "--cache-action",
                           "--run", original["id"], "--task", task, "--private", private,
                           "--into", capsule)["capsule"]
            imported[task] = received
            caps.append(capsule)
        cost = (time.perf_counter_ns() - start) / 1e6
        producer_scopes = {row["statement"]["scope"] for row in imported.values()}
        assert len(producer_scopes) == 1
        producer = producer_scopes.pop()
        print("capsules", len(caps), "capsule_bytes", sum(c.stat().st_size for c in caps),
              "pack_ms", round(cost, 3), "actions", [r["cache_action"] for r in imported.values()],
              file=sys.stderr)
        shutil.rmtree(donor)
        private.unlink()
        assert not donor.exists()
        select = tuple(arg for cap in caps for arg in ("--host-cache-capsule", cap)) + (
            "--host-cache-capsule-key", public, "--host-cache-capsule-project", producer)
        none_changed = {0, 1, 2, 3} if args.all_actions else {3}
        for family, modified, expected in [
            ("equivalent", set(), len(tasks)),
            ("other-lane", {1}, 3 if args.all_actions else 1),
            ("declared-input-changed", none_changed, 0),
        ]:
            for i in range(args.rounds):
                by_variant = {}
                order = ("fresh", "portable") if i % 2 == 0 else ("portable", "fresh")
                for variant in order:
                    with tempfile.TemporaryDirectory(dir=root, prefix="isolated-recipient-") as item:
                        destination = Path(item) / f"work-{variant}"
                        revision = seed(binary, destination, str(cc), str(ar), args.functions, modified)
                        cpu = cpu_ms()
                        start = time.perf_counter_ns()
                        receipt = run(destination, revision, select if variant == "portable" else ())
                        elapsed = (time.perf_counter_ns() - start) / 1e6
                        cpu = cpu_ms() - cpu
                        hits = receipt.get("task_replays", [])
                        proof = ""
                        assert len(hits) == (expected if variant == "portable" else 0), receipt
                        assert receipt["full_coverage"] == (not hits), receipt
                        if hits:
                            proofs = []
                            for hit in hits:
                                record = imported[hit["task"]]
                                assert hit["producer"] == original["id"]
                                assert hit["producer_project"] == producer
                                assert hit["action"] == record["cache_action"]
                                assert hit["capsule"]["signer"] == record["signer"]
                                proofs.append(hit["capsule"]["statement"])
                            proof = ";".join(sorted(proofs))
                        rows = cli(binary, destination, "pipeline", "artifacts", receipt["id"],
                                   "--project")["artifacts"]
                        artifacts = {item["task"]: item["artifact"]["id"] for item in rows}
                        assert len(artifacts) == 5, artifacts
                        by_variant[variant] = artifacts
                        out.writerow((family, i + 1, variant, f"{elapsed:.3f}", f"{cpu:.3f}", len(hits),
                                      artifacts["archive"], proof))
                assert by_variant["fresh"] == by_variant["portable"]
                sys.stdout.flush()


if __name__ == "__main__":
    main()
