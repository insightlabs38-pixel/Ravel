#!/usr/bin/env python3
"""Compare full local export with exact plain Project path output."""
import csv
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("fixture", Path(__file__).with_name(
    "project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
stock, candidate, donor, asset, scratch = [Path(x).resolve(strict=True) for x in sys.argv[1:6]]
pin, rounds = sys.argv[6], int(sys.argv[7])
assert fixture.digest(stock) != fixture.digest(candidate), "expected distinct implementations"
for binary, supports_paths in ((stock, False), (candidate, True)):
    help_text = subprocess.check_output([binary, "project", "workspace", "materialize", "--help"])
    assert (b"--select" in help_text) == supports_paths
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("pair", "implementation", "elapsed_ns", "cpu_s", "rss_kib",
              "files", "allocated_bytes", "verified_selected_bytes", "snapshot"))

with tempfile.TemporaryDirectory(dir=scratch, prefix="local-project-path-export-") as tmp:
    root = Path(tmp)
    app, lib, project = fixture.setup(stock, donor, pin, asset, root, "history")
    media = root / "media"
    media.mkdir()
    fixture.cli(stock, media, "init")
    shutil.copyfile(asset, media / "opaque")
    fixture.seed(stock, media, ["opaque"], "unselected existing build archive")
    fixture.cli(stock, project, "project", "component", "add", "media",
                "--repo", media, "--mount", "media")
    snap = fixture.cli(stock, project, "project", "snapshot", "create")["snapshot"]["id"]
    fixture.cli(stock, project, "project", "workspace", "create", "review", "--from", "main")
    expected = {
        "app/Cargo.toml": subprocess.check_output(["git", "-C", donor, "show", f"{pin}:Cargo.toml"]),
        "lib/stable": (lib / "stable").read_bytes(),
    }
    (app / "Cargo.toml").write_bytes(b"dirty app checkout ignored\n")
    (lib / "stable").write_bytes(b"dirty library checkout ignored\n")
    dest = root / "result"
    command = ("project", "workspace", "materialize", "review", "--into", dest)
    selection = ("--select", "lib/stable", "--select", "app/Cargo.toml")
    for pair in range(1, rounds + 1):
        arms = (("full", stock), ("paths", candidate))
        if not pair % 2:
            arms = arms[::-1]
        for name, tool in arms:
            report, elapsed, cpu, rss = fixture.timed(fixture.command(
                tool, project, *command, *(selection if name == "paths" else ())))
            result = report["workspace_export" if name == "paths" else "materialized"]
            assert result["snapshot"] == snap
            actual = {p.relative_to(dest).as_posix():p for p in dest.rglob("*") if p.is_file()}
            if name == "paths":
                assert set(actual) == set(expected)
                assert result["selected_paths"] == sorted(expected)
            else:
                assert fixture.digest(dest/"media/opaque") == fixture.digest(asset)
            for path, data in expected.items():
                assert actual[path].read_bytes() == data
            assert not (dest/".ravel-project").exists()
            allocated = sum(p.stat().st_blocks * 512 for p in actual.values())
            out.writerow((pair, name, elapsed, f"{cpu:.6f}", rss, len(actual), allocated,
                          sum(map(len, expected.values())), snap))
            sys.stdout.flush()
            shutil.rmtree(dest)

    media.rename(root / "offline-owner")
    original = subprocess.run(fixture.command(stock, project, *command), capture_output=True)
    assert original.returncode and not dest.exists()
    selected = fixture.cli(candidate, project, *command, *selection)["workspace_export"]
    assert selected["snapshot"] == snap and set(selected["selected_paths"]) == set(expected)
    assert {path:(dest/path).read_bytes() for path in expected} == expected
    assert fixture.cli(stock, project, "project", "snapshot", "show", "main")["snapshot"]["id"] == snap
    print(json.dumps({"source_git_pin": pin, "snapshot": snap,
                      "omitted_owner_offline": True, "dirty_checkout_ignored": True,
                      "full_refused_with_owner_offline": True}, sort_keys=True), file=sys.stderr)
