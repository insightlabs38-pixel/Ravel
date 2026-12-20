#!/usr/bin/env python3
"""Compare fresh bare Git representations of one exact native history (Linux)."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("native", type=Path)
p.add_argument("native_tip")
p.add_argument("expected_git_tip")
p.add_argument("parent_rows", type=Path, help="independent Git rev-list --parents output")
p.add_argument("scratch", type=Path)
p.add_argument("--algorithm", choices=["sha1", "sha256"], required=True)
p.add_argument("--order", default="loose,packed,packed,loose,repack")
p.add_argument("--large-blob-budget", type=int)
a = p.parse_args()
git_env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
               GIT_TERMINAL_PROMPT="0")


def run(*command, **kwargs):
    return subprocess.check_output(command, env=git_env, **kwargs)


def timed(command, output, errors):
    start = time.monotonic_ns()
    with output.open("wb") as out, errors.open("wb") as err:
        child = subprocess.Popen(command, stdout=out, stderr=err, env=git_env)
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
    if child.returncode:
        raise RuntimeError(f"{command}: {errors.read_text()}")
    return {"elapsed_ms": (time.monotonic_ns() - start) // 1_000_000,
            "peak_rss_kib": usage.ru_maxrss, "user_seconds": usage.ru_utime,
            "system_seconds": usage.ru_stime}


def bytes_on_disk(path):
    return int(run("du", "-sB1", path).split()[0])


def digest_file(name):
    with name.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


expected_parents = digest_file(a.parent_rows)
for arm in a.order.split(","):
    assert arm in {"loose", "packed", "repack", "packed-repack",
                   "repack-force", "packed-repack-force"}
    with tempfile.TemporaryDirectory(prefix=f"ravel-git-{arm}-", dir=a.scratch) as d:
        root = Path(d)
        dst = root / "export.git"
        command = [a.ravel.resolve(), "--json", "--at", a.native.resolve(), "git", "export",
                   "--from", a.native_tip, "--algorithm", a.algorithm,
                   "--preserve-device-names", "--into", dst]
        packed_input = arm.startswith("packed")
        if packed_input:
            command.append("--packed")
        if a.large_blob_budget is not None:
            command.extend(["--large-blob-budget", str(a.large_blob_budget)])
        metrics = timed(command, root / "receipt", root / "export.err")
        before_repack = bytes_on_disk(dst)
        git = ["git", "--git-dir", dst]
        repack = None
        if "repack" in arm:
            flags = "-adF" if arm.endswith("-force") else "-ad"
            repack = timed([*git, "repack", flags], root / "repack.out", root / "repack.err")
        assert run(*git, "rev-parse", "HEAD", text=True).strip() == a.expected_git_tip
        parents = root / "parents"
        with parents.open("wb") as out:
            subprocess.run([*git, "rev-list", "--parents", "HEAD"], check=True,
                           env=git_env, stdout=out)
        assert digest_file(parents) == expected_parents
        subprocess.run([*git, "fsck", "--strict", "--full"], check=True, env=git_env)
        count = len(run(*git, "cat-file", "--batch-all-objects",
                        "--batch-check=%(objectname)", text=True).splitlines())
        report = json.loads((root / "receipt").read_text())["export"]
        assert (report.get("object_storage") == "pack") == packed_input
        assert count == report["objects"], (count, report)
        print(json.dumps({"algorithm": a.algorithm, "arm": arm, "native_tip": a.native_tip,
                          "git_tip": a.expected_git_tip, "objects": count,
                          "ordered_parent_rows_sha256": expected_parents,
                          "strict_fsck": True, "allocated_bytes": bytes_on_disk(dst),
                          "staged_allocated_bytes_before_repack": before_repack,
                          "files": sum(f.is_file() for f in dst.rglob("*")),
                          "export": metrics, "repack": repack}, sort_keys=True), flush=True)
