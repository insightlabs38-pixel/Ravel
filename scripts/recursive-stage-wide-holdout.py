#!/usr/bin/env python3
"""Measure exact recursive discovery admission on 262,145 paths."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

if len(sys.argv) != 2:
    raise SystemExit("usage: recursive-stage-wide-holdout.py RAVEL_BINARY")
binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix=".ravel-wide-stage-", dir=".") as tmp:
    repo = Path(tmp)
    def cli(*args):
        return subprocess.run([binary, "--at", repo, "--json", *args], capture_output=True)
    assert cli("init").returncode == 0
    (repo / ".ravelignore").write_text("*.ignore\n")
    fixture = repo / "fixture"
    fixture.mkdir()
    for i in range(262_144):
        (fixture / f"{i:06}.ignore").touch()
    (fixture / "selected").write_bytes(b"one ordinary tracked candidate\n")
    first = cli("add", "--recursive", "fixture")
    assert first.returncode != 0 and b"--discovery-entries (262144)" in first.stderr, first.stderr
    second = cli("add", "--recursive", "--discovery-entries", "262145", "fixture")
    assert second.returncode == 0, second.stderr
    added = json.loads(second.stdout)["staged"]
    assert len(added) == 1 and added[0]["path"] == "fixture/selected"
    print(json.dumps({"directory_entries":262_145,"ignored_entries":262_144,
        "default_rejected":True,"exact_budget_accepted":True,"staged":added},separators=(",",":")))
