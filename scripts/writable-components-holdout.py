#!/usr/bin/env python3
"""Measure retained, independently writable Project checkouts on local storage."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def cli(binary, root, *args):
    command = [binary, "--json", "--at", root, *args]
    result = subprocess.run(command, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{command!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def physical(root):
    return sum(path.stat().st_blocks * 512 for path in root.rglob("*") if path.is_file())


def seed(binary, temp, asset):
    project, app, sibling = (temp / name for name in ("project", "owner-app", "owner-asset"))
    for directory in (project, app, sibling):
        directory.mkdir()
    cli(binary, project, "project", "init", "selected-workspaces")
    (app / "report.txt").write_text("exact independent app\n")
    (sibling / "data").write_bytes(b"small unrelated control")
    if asset is not None:
        shutil.copyfile(asset, sibling / "data")
    for name, root, file in (("app", app, "report.txt"), ("asset", sibling, "data")):
        cli(binary, root, "init")
        cli(binary, root, "add", file)
        cli(binary, root, "commit", "-m", "pinned workspace input",
            "--author-name", "Fixture", "--author-email", "fixture@example.test")
        cli(binary, project, "project", "component", "add", name, "--repo", root, "--mount", name)
    snapshot = cli(binary, project, "project", "snapshot", "create")["snapshot"]["id"]
    return project, snapshot


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--asset", required=True, type=Path, help="A real local binary or archive")
    p.add_argument("--rounds", type=int, default=6)
    opts = p.parse_args()
    binary = opts.binary.resolve()
    asset = opts.asset.resolve()
    out = csv.writer(sys.stdout)
    out.writerow(("family","round","mode","milliseconds","allocated_bytes","exact_app_sha256"))
    for family, src in (("real-asset", asset), ("small-control", None)):
        with tempfile.TemporaryDirectory(prefix="ravel-writable-selection-", dir=opts.scratch) as scratch:
            fixture = Path(scratch)
            project, snapshot = seed(binary, fixture, src)
            exact = hashlib.sha256(b"exact independent app\n").hexdigest()
            for n in range(opts.rounds):
                for mode in ("full","selected")[::1 if n % 2 == 0 else -1]:
                    with tempfile.TemporaryDirectory(prefix="worktree-", dir=fixture) as storage:
                        name, into = f"{mode}-{n}", Path(storage) / "workspace"
                        args = ["project", "workspace", "provision", name, "--from", snapshot, "--into", into]
                        if mode == "selected":
                            args += ["--component", "app"]
                        start = time.perf_counter_ns()
                        cli(binary, project, *args)
                        elapsed = (time.perf_counter_ns() - start) / 1e6
                        app = into / "app"
                        if hashlib.sha256((app / "report.txt").read_bytes()).hexdigest() != exact:
                            raise RuntimeError("app differs from its exact pin")
                        if (into / "asset").exists() != (mode == "full"):
                            raise RuntimeError("wrong physical selection")
                        cli(binary, app, "verify", "--deep")
                        status = cli(binary, project, "project", "workspace", "status", name)
                        row = next(r for r in status["components"] if r["name"] == "asset")
                        if bool(row.get("pinned_only")) != (mode == "selected") or row["issue"]:
                            raise RuntimeError(f"unexpected workspace status: {row}")
                        out.writerow((family,n+1,mode,f"{elapsed:.3f}",physical(into),exact))
                        cli(binary, project, "project", "workspace", "close", name)
                    sys.stdout.flush()


if __name__ == "__main__":
    main()
