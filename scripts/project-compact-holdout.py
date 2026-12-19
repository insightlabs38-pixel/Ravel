#!/usr/bin/env python3
"""Exact named Project archive comparisons on a real history and opaque control."""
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


def command(tool, at, *args):
    return [tool, "--json", "--at", at, *args]


def cli(tool, at, *args):
    return json.loads(subprocess.check_output(command(tool, at, *args), text=True))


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


def digest(path):
    with open(path, "rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def seed(tool, at, paths, msg):
    cli(tool, at, "add", *paths)
    return cli(tool, at, "commit", "-m", msg, "--author-name", "Archive",
               "--author-email", "fixture@example.test")


def setup(tool, git_root, pin, asset, root, family):
    app = root / "app"
    shell = root / "project"
    lib = root / "lib"
    lib.mkdir()
    shell.mkdir()
    cli(tool, lib, "init")
    (lib / "stable").write_text("an independent exact component\n")
    seed(tool, lib, ["stable"], "library baseline")
    if family == "history":
        git = root / "git.git"
        subprocess.run(["git", "-c", "protocol.file.allow=always", "clone", "--quiet", "--bare",
                        "--single-branch", "--no-tags", "--no-local", "-b", "develop",
                        git_root, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", pin], check=True)
        subprocess.run(["git", "-C", git, "branch", "older", pin + "~16"], check=True)
        cli(tool, root, "git", "import", git, "--into", app)
        shutil.rmtree(git)
        first = ["--pin", "app=branch:older"]
        second = ["--pin", "app=branch:develop"]
    else:
        app.mkdir()
        cli(tool, app, "init")
        shutil.copyfile(asset, app / "opaque")
        seed(tool, app, ["opaque"], "existing compressed package")
        first = []
        second = ["--pin", "app=@"]
    cli(tool, shell, "project", "init", "backup")
    for name, path in (("app", app), ("lib", lib)):
        cli(tool, shell, "project", "component", "add", name, "--repo", path, "--mount", name)
    cli(tool, shell, "project", "snapshot", "create", *first)
    cli(tool, shell, "project", "snapshot", "fork", "review", "--from", "main")
    if family == "opaque":
        (app / "notes").write_text("next exact snapshot\n")
        seed(tool, app, ["notes"], "minor source edit")
    cli(tool, shell, "project", "snapshot", "create", *second)
    return app, lib, shell


def bench(tool, old, source, pin, asset, scratch, families, rounds):
    print("after", digest(tool), "prior_raw", digest(old), "source", pin,
          "opaque", digest(asset),
          "fs", subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch], text=True).splitlines()[0],
          file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "stage", "pair", "profile", "elapsed_ns", "cpu_s",
                  "rss_kib", "archive_bytes", "allocated_bytes", "objects", "snapshot"))
    for family in families:
        with tempfile.TemporaryDirectory(prefix="compact-project-", dir=scratch) as tmp:
            root = Path(tmp)
            app, lib, project = setup(tool, source, pin, asset, root, family)
            prior = root / "prior-raw"
            expected = cli(old, project, "project", "bundle-refs", "--into", prior)["exchange"]
            old_digest = digest(prior)
            prior.unlink()
            archive = {k: root / k for k in ("raw", "compact")}
            for i in range(rounds):
                for variant in (("raw", "compact") if i % 2 == 0 else ("compact", "raw")):
                    dest = archive[variant]
                    flags = ("--compact",) if variant == "compact" else ()
                    r, ns, cpu, rss = timed(command(
                        tool, project, "project", "bundle-refs", "--into", dest, *flags))
                    assert r["exchange"] == expected
                    if variant == "raw" and i == 0:
                        assert digest(dest) == old_digest, "default raw bytes changed"
                    stat = dest.stat()
                    out.writerow((family, "write", i + 1, variant, ns, f"{cpu:.6f}", rss,
                                  stat.st_size, stat.st_blocks * 512, expected["objects"], expected["snapshot"]))
                    sys.stdout.flush()
                    if i + 1 != rounds:
                        dest.unlink()
            for source_dir in (app, lib, project):
                shutil.rmtree(source_dir)
            for i in range(rounds):
                for variant in (("compact", "raw") if i % 2 == 0 else ("raw", "compact")):
                    dest = root / "verify"
                    source_archive = archive[variant]
                    r, ns, cpu, rss = timed(command(tool, root, "project", "restore-refs", source_archive,
                                                    "--into", dest))
                    assert r["exchange"] == expected
                    proved = cli(tool, dest, "project", "doctor", "--all-refs", "--deep")["verification"]
                    assert proved["refs"] == expected["refs"]
                    assert proved["snapshots"] == expected["snapshots"]
                    if i == 0:
                        check = root / "checked-raw"
                        cli(tool, dest, "project", "bundle-refs", "--into", check)
                        assert digest(check) == old_digest
                        check.unlink()
                    stat = source_archive.stat()
                    out.writerow((family, "restore", i + 1, variant, ns, f"{cpu:.6f}", rss,
                                  stat.st_size, stat.st_blocks * 512, expected["objects"], expected["snapshot"]))
                    sys.stdout.flush()
                    shutil.rmtree(dest)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for label in ("candidate", "prior_raw", "git_source"):
        p.add_argument(label, type=Path)
    p.add_argument("pin")
    p.add_argument("asset", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=6)
    p.add_argument("--family", action="append", choices=["history", "opaque"])
    a = p.parse_args()
    if a.rounds < 4:
        p.error("at least four alternating pairs required")
    bench(str(a.candidate.resolve()), str(a.prior_raw.resolve()), a.git_source.resolve(), a.pin,
          a.asset.resolve(), a.scratch.resolve(), a.family or ["history", "opaque"], a.rounds)
