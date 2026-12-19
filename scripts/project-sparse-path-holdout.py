#!/usr/bin/env python3
"""Compare direct Project file export with clone-then-select on actual histories."""
import argparse
import csv
import importlib.util
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "project_fixture", Path(__file__).with_name("project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def child_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def bytes_on_disk(path):
    return sum(p.stat(follow_symlinks=False).st_blocks * 512 for p in path.rglob("*"))


def bench(tool, git, pin, asset, scratch, rounds):
    filesystem = subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch],
                                         text=True).splitlines()[0]
    print("binary", fixture.digest(tool), "source", pin, "filesystem", filesystem,
          "opaque", fixture.digest(asset), file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "pair", "variant", "wall_ns", "cpu_s", "private_allocated",
                  "selected_bytes", "selected_sha256"))
    for family, name in [("history", "Cargo.toml"), ("opaque", "notes")]:
        with tempfile.TemporaryDirectory(prefix="project-path-choice-", dir=scratch) as temp:
            root = Path(temp)
            app, lib, project = fixture.setup(tool, git, pin, asset, root, family)
            bank = root / "bank"
            fixture.cli(tool, root, "remote", "init", bank)
            receipt = fixture.cli(tool, project, "remote", "project-push", bank)["project_transfer"]
            project_id, snapshot = receipt["project"], receipt["snapshot"]
            if family == "history":
                expected = subprocess.check_output(["git", "-C", git, "show", f"{pin}:{name}"])
            else:
                expected = b"next exact snapshot\n"
            for location in (app, lib, project):
                shutil.rmtree(location)
            for pair in range(1, rounds + 1):
                variants = ("clone-select", "direct")
                if pair % 2 == 0:
                    variants = variants[::-1]
                for variant in variants:
                    scratch_clone = root / "clone"
                    output = root / "selected"
                    start_cpu, start_wall = child_seconds(), time.perf_counter_ns()
                    if variant == "clone-select":
                        result = fixture.cli(
                            tool, root, "remote", "project-clone-component", bank,
                            "--project", project_id, "--component", "app", "--into", scratch_clone
                        )["projection"]
                        fixture.cli(tool, scratch_clone, "materialize", "--path", name, "--into", output)
                    else:
                        result = fixture.cli(
                            tool, root, "remote", "project-export-paths", bank,
                            "--project", project_id, "--component", "app", "--select", name,
                            "--into", output,
                        )["export"]
                    wall, cpu = time.perf_counter_ns() - start_wall, child_seconds() - start_cpu
                    assert result["snapshot"] == snapshot
                    selected = output / name
                    assert selected.read_bytes() == expected
                    assert len(list(output.iterdir())) == 1
                    allocation = bytes_on_disk(scratch_clone) if scratch_clone.exists() else 0
                    out.writerow((family, pair, variant, wall, f"{cpu:.6f}", allocation,
                                  len(expected), fixture.digest(selected)))
                    sys.stdout.flush()
                    if scratch_clone.exists():
                        shutil.rmtree(scratch_clone)
                    shutil.rmtree(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("tool", "git"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("pin")
    parser.add_argument("asset", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 4:
        parser.error("at least four alternating pairs required")
    bench(args.tool.resolve(), args.git.resolve(), args.pin, args.asset.resolve(),
          args.scratch.resolve(), args.rounds)
