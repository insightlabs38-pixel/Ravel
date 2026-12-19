#!/usr/bin/env python3
"""Compare exact recent Run inventories from an exercised local CI store."""
import argparse
import csv
import hashlib
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed, digest = (helpers[k] for k in ("argv", "execute", "timed", "digest"))
parser = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "scratch"):
    parser.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
args = parser.parse_args()
assert digest(args.baseline) != digest(args.candidate)
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("limit", "round", "arm", "wall_ns", "cpu_s", "rss_kib", "receipt_sha256"))
with tempfile.TemporaryDirectory(dir=args.scratch, prefix="ravel-run-list-") as tmp:
    repo = Path(tmp)
    def old(*cmd):
        return execute(argv(args.baseline, repo, *cmd))
    old("init")
    (repo / "data").write_bytes(b"one explicitly declared input\n")
    (repo / "ci.toml").write_text("""schema=1
name='typecheck'
isolated_jobs=2
[[tasks]]
name='build'
argv=['/bin/sh','-c','cat data > product']
inputs=['data']
outputs=['product']
deterministic_host_cache=true
[[tasks]]
name='lint'
argv=['/bin/sh','-c','printf ok > report']
outputs=['report']
[[tasks]]
name='join'
needs=['build','lint']
argv=['/bin/sh','-c','cat product report > joined']
outputs=['joined']
""")
    (repo / "fail.toml").write_text("""schema=1
name='failing'
[[tasks]]
name='unit'
argv=['/bin/sh','-c','exit 7']
""")
    old("add", "data", "ci.toml", "fail.toml")
    old("commit", "-m", "deterministic list fixture", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    for index in range(108):
        if index % 12 == 11:
            subprocess.run(argv(args.baseline, repo, "pipeline", "run", "fail.toml",
                                "--trusted-host"), capture_output=True)
        else:
            flags = ("--host-cache-scope", "exact-list") if index % 3 else ()
            row = old("pipeline", "run", "ci.toml", "--trusted-host", *flags)["run"]
            assert row["state"] == "succeeded"
    full = old("pipeline", "list", "--limit", "100")["runs"]
    assert len(full) == 100
    assert any(r["state"] == "failed" for r in full)
    assert any(r["full_coverage"] for r in full)
    assert any(r.get("task_replays") for r in full)
    for row in full:
        assert old("pipeline", "status", row["id"])["run"] == row
    for count in (0, 1, 20, 100):
        command = ["pipeline", "list", "--limit", str(count)]
        canonical = subprocess.check_output(argv(args.baseline, repo, *command))
        assert canonical == subprocess.check_output(argv(args.candidate, repo, *command))
        for pair in range(10):
            arms = (("baseline", args.baseline), ("candidate", args.candidate))
            for label, binary in (arms if pair % 2 == 0 else arms[::-1]):
                value, elapsed, cpu, rss = timed(argv(binary, repo, *command))
                assert value["runs"] == full[:count]
                out.writerow((count, pair, label, elapsed, cpu, rss,
                              hashlib.sha256(canonical).hexdigest()))
                sys.stdout.flush()
