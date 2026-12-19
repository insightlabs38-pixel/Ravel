#!/usr/bin/env python3
"""Compare actual full and evidence-guided C DAG runs; exact selected artifacts."""
import argparse
import csv
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def fixture(binary, directory, rounds):
    def cli(*args):
        return json.loads(subprocess.check_output(
            [binary, "--json", "--at", directory, *args], text=True))
    cli("init")
    root = Path(directory)
    (root / "code").mkdir()
    (root / "shared").mkdir()
    tasks = ["schema=1", "name='c-observed-holdout'"]
    paths = []
    modules = 12
    for n in range(modules):
        leaf = f"mod{n:02}"
        name = f"compile{n:02}"
        c, h = f"code/{leaf}.c", f"shared/{leaf}.h"
        paths.extend((c, h))
        header = f"#define FACTOR {12 + n}u\n"
        (root / h).write_text(header)
        (root / c).write_text(f'#include "{leaf}.h"\n' + "\n".join(
            f"unsigned f_{n}_{i}(unsigned x) {{ "
            f"for (unsigned j=0; j<{2 + i%7}; ++j) x=x*FACTOR + (j ^ {i}u); "
            f"return (x ^ (x>>{1+i%5})); }}" for i in range(100)))
        objects, deps = f"{leaf}.o", f"{leaf}.d"
        args = ["cc", "-O1", "-MMD", "-MP", "-MF", deps, "-MT", objects, "-MT", deps,
                "-Ishared", "-c", c, "-o", objects]
        tasks.extend(["[[tasks]]", f'name="{name}"', f'argv={json.dumps(args)}',
                      f'inputs=["{c}"]', f'outputs=["{objects}","{deps}"]',
                      "[[tasks]]", f'name="check{n:02}"',
                      f'argv=["/bin/sh","-c","test -s {objects}"]',
                      f'inputs=["checks/{leaf}"]', f'needs=["{name}"]'])
    (root / "pipeline.toml").write_text("\n".join(tasks) + "\n")
    paths.append("pipeline.toml")

    def commit(message, *paths):
        cli("add", *paths)
        cli("commit", "-m", message, "--author-name", "Fixture", "--author-email",
            "fixture@example.test")
        return cli("show", "@")["id"]

    base = commit("native C build source", *paths)
    b = cli("pipeline", "run", "pipeline.toml", "--from", base, "--trusted-host")["run"]
    assert b["full_coverage"]
    (root / "shared/mod03.h").write_text("#define FACTOR 73u\n")
    edited = commit("change one discovered header", "shared/mod03.h")
    common = ["pipeline", "run", "pipeline.toml", "--from", edited, "--trusted-host"]
    flags = ["--focus-from", base, "--observed-from", b["id"]]
    for i in range(modules):
        flags.extend(("--depfile", f"compile{i:02}=mod{i:02}.d"))
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("round", "profile", "elapsed_ns", "executed", "skipped", "exact_compile03"))
    for pair in range(rounds):
        cid = {}
        for variant in (("full", "focused") if pair % 2 == 0 else ("focused", "full")):
            start = time.perf_counter_ns()
            run = cli(*common, *(flags if variant == "focused" else []))["run"]
            elapsed = time.perf_counter_ns() - start
            assert run["full_coverage"] == (variant == "full")
            attempts = run["attempts"]
            passed = sorted(a["task"] for a in attempts if a["state"] == "succeeded")
            skipped = [a for a in attempts if a["state"] == "skipped"]
            if variant == "focused":
                assert passed == ["check03", "compile03"], passed
                assert len(run["impact"]["observed"]) == modules
            else:
                assert len(passed) == modules * 2
            artifacts = cli("pipeline", "artifacts", run["id"])["artifacts"]
            cid[variant] = next(a["artifact"]["id"] for a in artifacts
                                if a["task"] == "compile03")
            out.writerow((pair + 1, variant, elapsed, len(passed), len(skipped), cid[variant]))
            sys.stdout.flush()
        assert cid["full"] == cid["focused"]
        if pair == 0:
            target = root / "exact-published-output"
            cli("pipeline", "export-artifact", cid["focused"], "--into", str(target))
            assert (target / "mod03.o").stat().st_size > 0
    print(f"baseline={base} target={edited} compiler={subprocess.check_output(['cc','--version'],text=True).splitlines()[0]}",
          file=sys.stderr)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("ravel", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=6)
    a = p.parse_args()
    if a.rounds < 4:
        p.error("at least four order-alternated pairs are required")
    with tempfile.TemporaryDirectory(prefix="ravel-compiler-focus-", dir=a.scratch) as d:
        fixture(str(a.ravel.resolve()), d, a.rounds)
