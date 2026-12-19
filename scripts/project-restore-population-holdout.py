#!/usr/bin/env python3
"""Paired exact Project archive and filesystem-bank restore timings."""
import argparse
import csv
import importlib.util
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

spec = importlib.util.spec_from_file_location("project_fixture", Path(__file__).with_name(
    "project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def bench(before, after, git, pin, asset, scratch, rounds):
    fs = subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch], text=True).splitlines()[0]
    old_digest, new_digest = fixture.digest(before), fixture.digest(after)
    assert old_digest != new_digest, "refusing to compare the same binary"
    print("filesystem", fs, "source", pin, "before", old_digest,
          "after", new_digest, "opaque", fixture.digest(asset), file=sys.stderr)
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("family", "route", "pair", "variant", "wall_ns", "cpu_s",
                   "rss_kib", "objects", "native_bytes", "snapshot"))
    for family, routes in [("history", ("raw","compact","bank")), ("opaque", ("compact","bank"))]:
        for route in routes:
            with tempfile.TemporaryDirectory(prefix="project-population-", dir=scratch) as tmp:
                root = Path(tmp)
                app, lib, project = fixture.setup(before, git, pin, asset, root, family)
                archive, bank = root / "checkpoint", root / "bank"
                if route == "bank":
                    fixture.cli(before, root, "remote", "init", bank)
                    source = fixture.cli(before, project, "remote", "project-push", bank)
                    pushed = source["project_transfer"]
                    expected_ref = {"main": pushed["snapshot"]}
                    project_id = pushed["project"]
                else:
                    flags = ("--compact",) if route == "compact" else ()
                    pushed = fixture.cli(before, project, "project", "bundle-refs", "--into", archive,
                                        *flags)["exchange"]
                    expected_ref = pushed["refs"]
                for owner in (app, lib, project):
                    shutil.rmtree(owner)
                exact = None
                for pair in range(rounds):
                    order = [("before",before),("after",after)]
                    if pair % 2:
                        order.reverse()
                    for variant, tool in order:
                        target = root / "restored"
                        if route == "bank":
                            args = ["remote", "project-clone", bank, "--project", project_id, "--into", target]
                        else:
                            args = ["project","restore-refs",archive,"--into",target]
                        value, ns, cpu, rss = fixture.timed(fixture.command(tool, root, *args))
                        receipt = value["project_transfer" if route == "bank" else "exchange"]
                        if exact is None:
                            exact = receipt
                        assert receipt == exact
                        proved = fixture.cli(tool,target,"project","doctor","--all-refs","--deep")["verification"]
                        assert proved["refs"] == expected_ref
                        assert proved["snapshots"] == receipt["snapshots"]
                        assert receipt["snapshot"] == pushed["snapshot"]
                        rows.writerow((family, route, pair + 1, variant, ns, f"{cpu:.6f}",
                                       rss, receipt["objects"], receipt["object_bytes"], receipt["snapshot"]))
                        sys.stdout.flush()
                        shutil.rmtree(target)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for label in ("before", "after", "git"):
        p.add_argument(label, type=Path)
    p.add_argument("pin")
    p.add_argument("asset", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=6)
    a = p.parse_args()
    if a.rounds < 4:
        p.error("at least four alternating pairs required")
    bench(a.before.resolve(), a.after.resolve(), a.git.resolve(), a.pin,
          a.asset.resolve(), a.scratch.resolve(), a.rounds)
