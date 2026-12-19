"""Interleaved full shared-pool audits, with actual overlapping/disjoint native roots."""
import argparse
import csv
import json
import pathlib
import random
import resource
import subprocess
import sys
import tempfile
import time

p = argparse.ArgumentParser()
p.add_argument("baseline", type=pathlib.Path)
p.add_argument("candidate", type=pathlib.Path)
p.add_argument("scratch", type=pathlib.Path)
p.add_argument("--pairs", type=int, default=8)
p.add_argument("--source", type=pathlib.Path, default=pathlib.Path.cwd())
p.add_argument("--revision", default="HEAD")
args = p.parse_args()
if not 2 <= args.pairs <= 30:
    p.error("use 2–30 interleaved pairs")
binaries = [args.baseline.resolve(), args.candidate.resolve()]

def cli(binary, *command):
    return json.loads(subprocess.check_output([binary, "--json", *command]))

paths = subprocess.check_output(
    ["git", "-C", args.source, "ls-tree", "-r", "--name-only", args.revision, "src"], text=True
).splitlines()[:96]
tracked = [subprocess.check_output(
    ["git", "-C", args.source, "show", f"{args.revision}:{path}"]) for path in paths]

def install_member(binary, work, pool, key, corpus_seed, source_rows):
    work.mkdir()
    cli(binary, "--at", work, "init", "--pool", pool)
    rng = random.Random(corpus_seed)
    paths = []
    for name, data in source_rows:
        (work / name).write_bytes(data)
        paths.append(name)
    for slot in range(4):
        name = f"opaque-{slot}"
        (work / name).write_bytes(rng.randbytes(8 << 20))
        paths.append(name)
    cli(binary, "--at", work, "add", *paths)
    cli(binary, "--at", work, "commit", "-m", key, "--author-name", "Fixture",
        "--author-email", "fixture@example.test")

writer = csv.writer(sys.stdout)
writer.writerow(["profile", "pair", "variant", "wall_ms", "cpu_ms", "observed", "retained"])
for profile in ["overlap", "disjoint"]:
    with tempfile.TemporaryDirectory(prefix="ravel-audit-shared-", dir=args.scratch) as name:
        root = pathlib.Path(name)
        pool = root / "pool"
        cli(binaries[0], "pool", "init", pool)
        for member in range(3):
            # Same native source files for overlapping roots. In the control
            # each member has a disjoint partition and different opaque files.
            source_rows = tracked if profile == "overlap" else tracked[member::3]
            install_member(binaries[0], root / f"member-{member}", pool, f"commit-{member}",
                9128 if profile == "overlap" else 9128 + member,
                [(f"file-{i:03}.rs", data) for i, data in enumerate(source_rows)])
        initial = cli(binaries[0], "pool", "audit", pool, "--deep")
        assert cli(binaries[1], "pool", "audit", pool, "--deep") == initial
        assert initial["audit"]["observed"] == 3
        assert initial["audit"]["objects_unseen_in_observed_roots"] == 0
        for pair in range(args.pairs):
            for variant in ([0, 1] if pair % 2 == 0 else [1, 0]):
                cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
                start = time.perf_counter()
                assert cli(binaries[variant], "pool", "audit", pool, "--deep") == initial
                elapsed = time.perf_counter() - start
                after = resource.getrusage(resource.RUSAGE_CHILDREN)
                cpu_delta = after.ru_utime + after.ru_stime - cpu.ru_utime - cpu.ru_stime
                writer.writerow([profile, pair, ["baseline", "candidate"][variant],
                    f"{elapsed * 1000:.3f}", f"{cpu_delta * 1000:.3f}",
                    initial["audit"]["observed"], initial["audit"]["retained_objects_observed"]])
