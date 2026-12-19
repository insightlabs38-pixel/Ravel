#!/usr/bin/env python3
"""Paired, verified exports of actual captured native CI artifacts."""
import csv
import importlib.util
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "fixture", Path(__file__).with_name("project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
stock, trial, asset, scratch = [Path(x).resolve(strict=True) for x in sys.argv[1:5]]
pairs = int(sys.argv[5])
assert pairs >= 1
binaries = (fixture.digest(stock), fixture.digest(trial))
assert binaries[0] != binaries[1], "expected independently built executables"
source_sha = fixture.digest(asset)
print("binaries", *binaries, "source asset", source_sha, "filesystem",
      subprocess.check_output(["findmnt", "-T", scratch, "-n", "-o", "FSTYPE"],
                              text=True).strip(), file=sys.stderr)
def timed(argv):
    meter = Path(os.environ["RAVEL_HOLDOUT_CHILD_USAGE"]).resolve(strict=True)
    start = time.perf_counter_ns()
    proc = subprocess.run([meter, *argv], capture_output=True)
    elapsed = time.perf_counter_ns() - start
    err = proc.stderr.decode()
    assert proc.returncode == 0, err
    usage = [line for line in err.splitlines() if line.startswith("ravel-holdout-usage:")]
    assert len(usage) == 1, err
    _, rss, cpu = usage[0].split(":")
    return json.loads(proc.stdout), elapsed, float(cpu), int(rss)


out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("fixture", "pair", "implementation", "elapsed_ns", "cpu_s", "rss_kib",
              "file_count", "payload_bytes", "allocated_file_bytes", "artifact"))
for layout in ("opaque-64mib", "92-small-files"):
    with tempfile.TemporaryDirectory(dir=scratch, prefix="atomic-artifact-cli-") as directory:
        root = Path(directory)
        repo = root / "repo"
        repo.mkdir()
        fixture.cli(stock, repo, "init")
        source = repo / "input"
        source.mkdir()
        if layout == "opaque-64mib":
            body = asset.read_bytes()
            opaque = source / "package-image"
            with opaque.open("wb") as stream:
                remaining = (64 << 20) + 31
                while remaining:
                    part = min(remaining, len(body))
                    assert part
                    stream.write(memoryview(body)[:part])
                    remaining -= part
        else:
            with asset.open("rb") as data:
                for i in range(91):
                    (source / f"sample-{i:03}").write_bytes(data.read(4096))
        (source / "tool").write_bytes(b"#!/bin/sh\nprintf fixture\\n\n")
        inputs = sorted(f for f in source.iterdir() if f.is_file())
        names = ["dist/a/b/" + f.name for f in inputs]
        shell = ("mkdir -p dist/a/b && cp input/* dist/a/b/ "
                 "&& chmod 0755 dist/a/b/tool")
        (repo/"pipeline.toml").write_text(
            "schema=1\nname='export-fixture'\n[[tasks]]\nname='pack'\n"
            + "argv=" + json.dumps(["/bin/sh", "-c", shell]) + "\n"
            + "outputs=" + json.dumps(names) + "\n")
        snapshot = {name: (fixture.digest(f), f.stat().st_size)
                    for name, f in zip(names, inputs)}
        fixture.seed(stock, repo, ["pipeline.toml"] +
                     [p.relative_to(repo).as_posix() for p in inputs], "exact staged inputs")
        run = fixture.cli(stock, repo, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
        assert run["state"] == "succeeded"
        artifacts = fixture.cli(stock, repo, "pipeline", "artifacts", run["id"])["artifacts"]
        assert len(artifacts) == 1 and artifacts[0]["task"] == "pack"
        artifact = artifacts[0]["artifact"]
        assert sorted(entry["path"] for entry in artifact["entries"]) == sorted(names)
        into = root / "result"
        for pair in range(1, pairs + 1):
            arms = (("legacy", stock), ("atomic", trial))
            if pair % 2 == 0:
                arms = arms[::-1]
            for label, binary in arms:
                record, wall, cpu, rss = timed(fixture.command(
                    binary, repo, "pipeline", "export-artifact", artifact["id"], "--into", into))
                assert record["artifact"] == artifact
                seen = {path.relative_to(into).as_posix(): path
                        for path in into.rglob("*") if path.is_file()}
                assert set(seen) == set(snapshot)
                for name, path in seen.items():
                    expected, size = snapshot[name]
                    assert fixture.digest(path) == expected and path.stat().st_size == size
                    assert bool(path.stat().st_mode & stat.S_IXUSR) == name.endswith("/tool")
                payload = sum(size for _, size in snapshot.values())
                allocated = sum(p.stat().st_blocks * 512 for p in seen.values())
                out.writerow((layout, pair, label, wall, f"{cpu:.6f}", rss,
                              len(seen), payload, allocated, artifact["id"]))
                sys.stdout.flush()
                shutil.rmtree(into)
