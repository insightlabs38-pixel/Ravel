#!/usr/bin/env python3
"""Compare verified compiler overlap and artifacts with ordinary and weighted DAGs."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def cli(binary, root, *args):
    result = subprocess.run([binary, "--at", root, "--json", *args], capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def seed(binary, root, log, weighted, cc, ar):
    root.mkdir()
    cli(binary, root, "init")
    lines = ["schema=1", "name='compiler-reservations'", "isolated_jobs=3"]
    if weighted:
        lines.append("resource_capacity=3")
    names = ("heavy-a", "heavy-b", "light")
    for n, (name, functions) in enumerate(zip(names, (2000, 2400, 64), strict=True)):
        name = name.replace("-", "_")
        (root / f"{name}.c").write_text(
            "\n".join(
                f"unsigned f_{n}_{k}(unsigned x) {{ unsigned y = x ^ {k+7}u; "
                f"return (y * {k+123}u + (x >> {k%15+1})) ^ (y << {k%7+1}); }}"
                for k in range(functions)
            ) + "\n"
        )
        lines.extend([
            "[[tasks]]", f"name='{names[n]}'",
            "argv=" + json.dumps([sys.executable, "meter.py", str(log), name,
                                 cc, "-O2", "-g0", "-c", f"{name}.c", "-o", f"{name}.o"]),
            f"outputs=['{name}.o']",
        ])
        if weighted and name != "light":
            lines.append("resource_weight=2")
    lines.extend([
        "[[tasks]]", "name='linked-archive'", "needs=" + json.dumps(names),
        "argv=" + json.dumps([ar, "crD", "library.a", "heavy_a.o", "heavy_b.o", "light.o"]),
        "outputs=['library.a']",
    ])
    (root / "pipeline.toml").write_text("\n".join(lines) + "\n")
    (root / "meter.py").write_text("""import os, subprocess, sys, time
path, name, *command = sys.argv[1:]
def record(event):
    fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    try:
        os.write(fd, f"{name} {event} {time.monotonic_ns()}\\n".encode())
    finally:
        os.close(fd)
record("start")
subprocess.run(command, check=True)
record("end")
""")
    cli(binary, root, "add", "pipeline.toml", "meter.py", "heavy_a.c", "heavy_b.c", "light.c")
    cli(binary, root, "commit", "-m", "Compile independently and join verified archives",
        "--author-name", "Fixture", "--author-email", "fixture@example.test")


def run(binary, work, log, output, ar):
    if log.exists():
        log.unlink()
    started = time.perf_counter_ns()
    report = cli(binary, work, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    millis = (time.perf_counter_ns() - started) / 1e6
    if not report["full_coverage"] or report["state"] != "succeeded":
        raise RuntimeError("holdout did not run the complete graph")
    events = {}
    for line in log.read_text().splitlines():
        name, event, stamp = line.split()
        events.setdefault(name, {})[event] = int(stamp)
    def overlaps(a, b):
        x, y = events[a], events[b]
        return min(x["end"], y["end"]) > max(x["start"], y["start"])
    artifacts = cli(binary, work, "pipeline", "artifacts", report["id"])["artifacts"]
    ids = {row["task"]: row["artifact"]["id"] for row in artifacts}
    cli(binary, work, "pipeline", "export-artifact", ids["linked-archive"], "--into", output)
    members = subprocess.check_output([ar, "t", output / "library.a"]).splitlines()
    if members != [b"heavy_a.o", b"heavy_b.o", b"light.o"]:
        raise RuntimeError(f"artifact archive omitted a compile lane: {members!r}")
    return ids, overlaps("heavy_a", "heavy_b"), (
        overlaps("heavy_a", "light") or overlaps("heavy_b", "light")
    ), millis


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    cc, ar = shutil.which("cc"), shutil.which("ar")
    if not cc or not ar or args.rounds < 1:
        parser.error("requires cc, ar, and at least one trial")
    binary = args.ravel.resolve()
    with tempfile.TemporaryDirectory(prefix="ravel-weighted-dag-", dir=args.scratch) as tmp:
        root = Path(tmp)
        modes = ("ordinary", "weighted")
        for mode in modes:
            seed(binary, root / mode, root / f"{mode}.txt", mode == "weighted", cc, ar)
        exact = None
        ordinary_overlap = False
        for trial in range(args.rounds):
            for mode in modes[::1 if trial % 2 == 0 else -1]:
                ids, heavy, mixed, latency = run(
                    binary, root / mode, root / f"{mode}.txt", root / f"{mode}-{trial}", ar
                )
                if exact is not None and ids != exact:
                    raise RuntimeError("compile or archive IDs differ")
                if mode == "weighted" and (heavy or not mixed):
                    raise RuntimeError("weighted admission did not separate heavy lanes and backfill light work")
                if mode == "ordinary":
                    ordinary_overlap |= heavy
                exact = ids
                print(json.dumps({"round": trial + 1, "mode": mode, "heavy_overlap": heavy,
                                  "mixed_overlap": mixed, "wall_ms": round(latency, 3),
                                  "artifact": ids["linked-archive"]}), flush=True)
        if not ordinary_overlap:
            raise RuntimeError("independent heavy compiler overlap was not observed on the control")


if __name__ == "__main__":
    main()
