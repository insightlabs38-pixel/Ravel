#!/usr/bin/env python3
"""Pair real isolated CI runs with the same immutable artifact and small controls."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def completed(argv):
    return json.loads(subprocess.check_output(argv, text=True))


def timed(argv):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        job = subprocess.Popen(argv, stdout=out, stderr=err)
        _, status, usage = os.wait4(job.pid, 0)
        elapsed = time.perf_counter_ns() - start
        job.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        if job.returncode:
            raise RuntimeError(err.read().decode(errors="replace"))
        return json.load(out), elapsed, usage.ru_stime + usage.ru_utime, usage.ru_maxrss


def fixture(tool, root, data, family):
    def cli(*args):
        return completed([tool, "--json", "--at", root, *args])
    cli("init")
    payload = data if family != "small" else data[:8192]
    (root / "payload").write_bytes(payload)
    paths = ["payload", "pipeline.toml"]
    if family != "large":
        (root / "small").mkdir()
        for idx in range(128):
            path = f"small/source-{idx:03}"
            (root / path).write_bytes(data[idx * 4096:(idx + 1) * 4096])
            paths.append(path)
    spec = ["schema=1", "name='isolated-copy-holdout'", "isolated_jobs=4"]
    deps = []
    for n in range(4):
        name = f"worker{n}"
        deps.append(name)
        cmd = (f"set -e; head -c 128 payload > result{n}; "
               f"printf Z | dd of=payload bs=1 count=1 conv=notrunc 2>/dev/null; "
               "test \"$(head -c 1 payload)\" = Z")
        spec += ["[[tasks]]", f'name="{name}"', f'argv={json.dumps(["/bin/sh","-c",cmd])}',
                 f'outputs=["result{n}"]']
    spec += ["[[tasks]]", "name='join'", f'needs={json.dumps(deps)}',
             'argv=["/bin/sh","-c","cat result0 result1 result2 result3 > joined"]',
             'outputs=["joined"]']
    (root / "pipeline.toml").write_text("\n".join(spec) + "\n")
    cli("add", *paths)
    cli("commit", "-m", "isolated copy fixture", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    return cli("show", "@")["id"], payload[:128] * 4, len(payload)


def bench(before, after, asset, scratch, rounds):
    data = asset.read_bytes()
    assert len(data) > 4 << 20
    fs = subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", str(scratch)], text=True).splitlines()[0]
    print(f"fs={fs} asset={hashlib.sha256(data).hexdigest()} bytes={len(data)}", file=sys.stderr)
    for variant, tool in [("before", before), ("after", after)]:
        with open(tool, "rb") as binary:
            print(variant, hashlib.file_digest(binary, "sha256").hexdigest(), file=sys.stderr)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("fs", "family", "pair", "variant", "wall_ns", "cpu_s",
                     "rss_kib", "artifact", "exact_source", "asset_bytes"))
    for family in ("large", "mixed", "small"):
        with tempfile.TemporaryDirectory(prefix="isolated-file-copy-", dir=scratch) as tmp:
            root = Path(tmp)
            rev, exact, size = fixture(before, root, data, family)
            expected = None
            for i in range(rounds):
                order = (("after", after), ("before", before)) if i % 2 else (("before", before), ("after", after))
                for label, tool in order:
                    def cli(*args):
                        return completed([tool, "--json", "--at", root, *args])
                    result, ns, cpu, rss = timed([tool, "--json", "--at", root, "pipeline", "run",
                                                "pipeline.toml", "--trusted-host", "--from", rev])
                    run = result["run"]
                    assert run["full_coverage"] and run["history"] == rev
                    assert all(a["state"] == "succeeded" for a in run["attempts"])
                    recorded = cli("pipeline", "artifacts", run["id"])["artifacts"]
                    joined = next(x["artifact"]["id"] for x in recorded if x["task"] == "join")
                    if expected is None:
                        expected = joined
                    assert expected == joined
                    if i == 0:
                        out = root / f"materialized-{label}"
                        cli("pipeline", "export-artifact", joined, "--into", out)
                        assert (out / "joined").read_bytes() == exact
                        assert (root / "payload").read_bytes().startswith(exact[:128])
                    writer.writerow((fs, family, i + 1, label, ns, f"{cpu:.6f}", rss,
                                     joined, rev, size))
                    sys.stdout.flush()
                    # Drop only this disposable fixture's large private capture.
                    generated = root / ".ravel" / "runtime" / run["id"] / "source"
                    if generated.exists():
                        shutil.rmtree(generated)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for label in ("before", "after", "asset", "scratch"):
        p.add_argument(label, type=Path)
    p.add_argument("--rounds", type=int, default=8)
    a = p.parse_args()
    if a.rounds < 4:
        p.error("need at least four order-alternating pairs")
    bench(str(a.before.resolve()), str(a.after.resolve()), a.asset.resolve(), a.scratch.resolve(), a.rounds)
