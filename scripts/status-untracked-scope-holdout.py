#!/usr/bin/env python3
"""Compare literal untracked status with byte-checked full status filtering."""
import argparse
import csv
import json
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("status-holdout.py")))
generate, run = helpers["generate"], helpers["run"]
p = argparse.ArgumentParser(description=__doc__)
for name in ("before", "after", "source", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
p.add_argument("revision")
p.add_argument("--rounds", type=int, default=9)
a = p.parse_args()
if not 3 <= a.rounds <= 24:
    p.error("choose 3–24 paired rounds")
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("family", "pair", "position", "mode", "wall_ns", "cpu_ns", "rss_kib", "rows"))


def measure(command):
    # Core CLI outputs are small; meter the process independent of JSON parsing.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        job = subprocess.Popen(command, stdout=out, stderr=err)
        _, status, usage = os.wait4(job.pid, 0)
        elapsed = time.perf_counter_ns() - start
        job.returncode = os.waitstatus_to_exitcode(status)
        if job.returncode:
            err.seek(0)
            raise RuntimeError(err.read().decode(errors="replace"))
        out.seek(0)
        return out.read(), elapsed, round(1e9*(usage.ru_utime+usage.ru_stime)), usage.ru_maxrss


with tempfile.TemporaryDirectory(prefix="ravel-scoped-untracked-", dir=a.scratch) as box:
    for family, scope in (("source", "src"), ("wide", "group-00"), ("large", "group-00")):
        root = Path(box) / family
        git, into = root / "source", root / "native"
        git.mkdir(parents=True)
        files = generate(git, family, a.source, a.revision)
        run(a.before, "git", "import", git, "--into", into)
        wrote = False
        for original in files:
            relative = original.relative_to(git)
            dest = into / relative
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(original, dest)
            if not wrote and relative.as_posix().startswith(f"{scope}/"):
                with dest.open("ab") as stream:
                    stream.write(b"\nscoped working edit\n")
                wrote = True
        assert wrote, "must have one real tracked change in scope"
        (into / ".ravelignore").write_text("**/discard/\n")
        folders = (scope, f"{scope}-sibling", "independent")
        for folder in folders:
            new = into / folder / "local"
            new.mkdir(parents=True)
            depth = 400 if family == "wide" else 16
            for n in range(depth):
                (new / f"{n:04}.txt").write_text("ordinary untracked fixture\n")
            discard = new / "discard"
            discard.mkdir()
            (discard / "hidden").write_text("never enumerated\n")
        flags = ("--json", "--at", into, "status", "--ignored")
        full = run(a.before, *flags)
        target = [row for row in json.loads(full)["paths"]
                  if row["path"] == scope or row["path"].startswith(f"{scope}/")]
        assert len(target) == (402 if family == "wide" else 18)
        assert any(row["path"] == f"{scope}/local/discard" and row["working"] == "ignored"
                   for row in target)
        variants = (
            ("before_full", a.before, flags),
            ("after_full", a.after, flags),
            ("scoped", a.after, (*flags, "--path", scope)),
        )
        for i in range(a.rounds):
            order = variants[i % 3:] + variants[:i % 3]
            if (i // 3) % 2:
                order = order[::-1]
            for position, (key, binary, cmd) in enumerate(order):
                actual, ns, cpu, rss = measure([binary, *cmd])
                rows = json.loads(actual)["paths"]
                if key == "scoped":
                    assert rows == target, (family, rows)
                else:
                    assert actual == full, family
                writer.writerow((family, i+1, position+1, key, ns, cpu, rss, len(rows)))
            sys.stdout.flush()
        shutil.rmtree(root)
