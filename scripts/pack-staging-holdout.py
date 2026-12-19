#!/usr/bin/env python3
"""Measure attached-pack publication after adding private stage leases."""
import argparse
import csv
import importlib.util
from pathlib import Path
import shutil
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "project_fixture", Path(__file__).with_name("project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def bench(old, new, git, pin, scratch):
    print("before", fixture.digest(old), "after", fixture.digest(new), "source", pin, file=sys.stderr)
    assert fixture.digest(old) != fixture.digest(new)
    output = csv.writer(sys.stdout, lineterminator="\n")
    output.writerow(("family", "pair", "variant", "wall_ns", "cpu_s", "rss_kib",
                     "records", "pack_bytes", "pack"))
    for family in ("one-small-blob", "real-history"):
        with tempfile.TemporaryDirectory(prefix="pack-attach-lease-", dir=scratch) as tmp:
            root = Path(tmp)
            donor = root / "source.pack"
            if family == "real-history":
                source, _lib, _project = fixture.setup(old, git, pin, None, root, "history")
                rev = "branch:develop"
            else:
                source = root / "source"
                source.mkdir()
                fixture.cli(old, source, "init")
                (source / "small").write_bytes(b"small exact native record\n")
                fixture.seed(old, source, ["small"], "attach control")
                rev = "@"
            fixture.cli(old, source, "pack", "from-revision", rev, "--into", donor)
            exact = None
            for pair in range(1, 7):
                order = [("before", old), ("after", new)]
                if pair % 2 == 0:
                    order.reverse()
                for variant, binary in order:
                    receiver = root / "receiver"
                    receiver.mkdir()
                    fixture.cli(binary, receiver, "init")
                    row, ns, cpu, rss = fixture.timed(
                        fixture.command(binary, receiver, "pack", "attach", donor))
                    attach = row["attachment"]
                    if exact is None:
                        exact = attach
                    assert attach == exact
                    registered = receiver / ".ravel" / "pool" / "packs" / (attach["pack"] + ".pack")
                    verdict = fixture.cli(binary, receiver, "pack", "verify", registered)
                    assert verdict["records"] == attach["entries"]
                    if variant == "after":
                        stages = fixture.cli(binary, receiver, "pack", "staging")["staging"]
                        assert stages["staged_files"] == 0
                    output.writerow((family, pair, variant, ns, f"{cpu:.6f}", rss,
                                     attach["entries"], attach["bytes"], attach["pack"]))
                    sys.stdout.flush()
                    shutil.rmtree(receiver)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("old", "new", "git"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch", type=Path)
    args = parser.parse_args()
    bench(args.old.resolve(), args.new.resolve(), args.git.resolve(), args.pin, args.scratch.resolve())
