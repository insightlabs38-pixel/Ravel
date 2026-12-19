#!/usr/bin/env python3
"""Paired CLI measurement for exact local Project workspace inventories."""
import argparse
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import uuid

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("fixture", Path(__file__).with_name(
    "project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def seed_catalog(db, size, snapshots):
    with sqlite3.connect(db) as connection:
        connection.execute("PRAGMA foreign_keys=ON")
        connection.execute("DELETE FROM active_project_workspace")
        connection.execute("DELETE FROM project_workspaces")
        rows = []
        for i in range(size):
            name = f"{'B' if i % 2 else 'a'}-View-{i:04}"
            pin = snapshots[i % 2]
            rows.append((str(uuid.UUID(int=i + 1)), name, bytes.fromhex(pin)))
        connection.executemany("INSERT INTO project_workspaces VALUES(?,?,?)", reversed(rows))
        return sorted(
            [{"id": ident, "name": name, "snapshot": pin.hex(), "active": False}
             for ident, name, pin in rows], key=lambda row: row["name"].lower()
        )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("baseline", "candidate", "source"):
        p.add_argument(key, type=Path)
    p.add_argument("pin")
    p.add_argument("asset", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=10)
    a = p.parse_args()
    stock, trial, donor, asset, scratch = [x.resolve(strict=True) for x in
                                               [a.baseline, a.candidate, a.source, a.asset, a.scratch]]
    tested = (fixture.digest(stock), fixture.digest(trial))
    if tested[0] == tested[1]:
        raise ValueError("workspace listing comparison requires distinct benchmark binaries")
    print("binaries", *tested, "source", a.pin,
          "filesystem", subprocess.check_output(["findmnt", "-T", scratch, "-n", "-o", "FSTYPE"],
                                                text=True).strip(), file=sys.stderr)
    output = csv.writer(sys.stdout, lineterminator="\n")
    output.writerow(("views", "pair", "implementation", "elapsed_ns", "cpu_s", "rss_kib",
                     "exact_digest"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-project-view-list-") as tmp:
        root = Path(tmp)
        _, _, project = fixture.setup(trial, donor, a.pin, asset, root, "history")
        snapshots = [fixture.cli(trial, project, "project", "snapshot", "show", ref)["snapshot"]["id"]
                     for ref in ("review", "main")]
        fixture.cli(trial, project, "project", "workspace", "create", "initial", "--from", "main")
        db = project / ".ravel-project/state.sqlite"
        for count in (1, 8, 64, 256, 1000):
            expected = seed_catalog(db, count, snapshots)
            selected = expected[len(expected) // 2]
            active = fixture.cli(trial, project, "project", "workspace", "open",
                                 selected["name"].swapcase())["workspace"]
            selected["active"] = True
            assert active == selected
            command = ("project", "workspace", "list")
            for i in range(1, a.rounds + 1):
                order = (("baseline", stock), ("batched", trial))
                if i % 2 == 0:
                    order = order[::-1]
                for name, binary in order:
                    result, ns, cpu, rss = fixture.timed(fixture.command(binary, project, *command))
                    assert result["workspaces"] == expected, (count, name)
                    digest = hashlib.sha256(json.dumps(expected, sort_keys=True).encode()).hexdigest()
                    output.writerow((count, i, name, ns, f"{cpu:.6f}", rss, digest))
                    sys.stdout.flush()
        seed_catalog(db, 1001, snapshots)
        for binary in (stock, trial):
            result = subprocess.run(fixture.command(binary, project, *command), capture_output=True)
            assert result.returncode != 0 and not result.stdout
            assert b"Project workspace listing exceeds its limit" in result.stderr


if __name__ == "__main__":
    main()
