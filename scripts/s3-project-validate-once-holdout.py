#!/usr/bin/env python3
"""Exact RustFS Project restore and component lookup over real published history."""
import argparse
import csv
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed, digest = (helpers[k] for k in ("argv", "execute", "timed", "digest"))
parser = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "ripgrep_bare", "scratch"):
    parser.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
parser.add_argument("--selected-only", action="store_true")
a = parser.parse_args()
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", str(a.ripgrep_bare)]
assert subprocess.check_output([*git, "rev-parse", "compat-holdout"], text=True).strip() == pin
prior = subprocess.check_output([*git, "rev-parse", "compat-holdout~20"], text=True).strip()
assert digest(a.baseline) != digest(a.candidate)
endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
assert urllib.parse.urlsplit(endpoint).hostname in ("127.0.0.1", "::1", "localhost")
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("scope", "snapshots", "pair", "arm", "ns", "cpu_s", "rss_kib", "head"))
with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-s3-verify-once-") as d:
    root = Path(d)
    app, config, project = (root / k for k in ("app", "meta", "project"))
    config.mkdir()
    project.mkdir()
    def old(at, *command):
        return execute(argv(a.baseline, at, *command))
    old(root, "git", "import", a.ripgrep_bare, "--branch", "compat-holdout", "--into", app)
    pins = [old(app, "git", "map", x)["native"] for x in (pin, prior)]
    old(config, "init")
    (config / "settings").write_bytes(b"independently owned component\n")
    old(config, "add", "settings")
    old(config, "commit", "-m", "independent fixture",
        "--author-name", "Fixture", "--author-email", "fixture@example.test")
    old(project, "project", "init", "history-scoped-import")
    for repo, name in ((app, "app"), (config, "config")):
        old(project, "project", "component", "add", name, "--repo", repo, "--mount", name)
    previous = 0
    for snapshots, modes in ((4, ("full", "selected")), (384, ("full", "selected"))):
        for n in range(previous, snapshots):
            receipt = old(project, "project", "snapshot", "create",
                          "--pin", f"app=commit:{pins[(n//10)%2]}")["snapshot"]
        previous = snapshots
        snap = receipt["id"]
        profile = ("remote", "s3", "--endpoint", endpoint, "--bucket",
                   os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", f"ravel-bank-plan/{uuid.uuid4()}")
        old(project, *profile, "init")
        pushed = old(project, *profile, "project-push", "--from", snap)["project_transfer"]
        assert pushed["snapshot"] == snap
        if snapshots > 4:
            for local in (app, config, project):
                shutil.rmtree(local)
        for scope in (("selected",) if a.selected_only else modes):
            expected = None
            for pair in range(8):
                variants = (("old", a.baseline), ("new", a.candidate))
                for mode, exe in (variants if pair % 2 == 0 else variants[::-1]):
                    target = root / "restored"
                    operation = ["project-clone"] if scope == "full" else [
                        "project-clone-component", "--component", "config",
                    ]
                    got, ns, cpu, rss = timed(argv(exe, root, *profile, *operation,
                                                   "--project", pushed["project"], "--into", target))
                    if expected is None:
                        expected = got
                    assert got == expected
                    if scope == "full":
                        proof = execute(argv(exe, target, "project", "doctor", "--all-refs", "--deep"))
                        assert proof["verification"]["refs"] == {"main": snap}
                    else:
                        inspect = execute(argv(exe, target, "verify", "--deep"))
                        assert inspect["verification"]["objects"]["commits"] == 1
                    out.writerow((scope, snapshots, pair, mode, ns, cpu, rss, snap))
                    sys.stdout.flush()
                    shutil.rmtree(target)
