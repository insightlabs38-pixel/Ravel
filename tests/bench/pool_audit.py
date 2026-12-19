"""Interleaved *inventory* comparison, with valid retained objects and synthetic loose names."""
import argparse
import json
import pathlib
import resource
import statistics
import subprocess
import tempfile
import time

p = argparse.ArgumentParser()
p.add_argument("--baseline", type=pathlib.Path, required=True)
p.add_argument("--candidate", type=pathlib.Path, required=True)
p.add_argument("--count", type=int, default=65536)
p.add_argument("--pairs", type=int, default=8)
p.add_argument("--tmpdir", type=pathlib.Path)
args = p.parse_args()
if not 256 <= args.count <= 500_000 or not 2 <= args.pairs <= 30:
    p.error("use 256–500,000 fixture objects and 2–30 interleaved pairs")
baseline, candidate = args.baseline.resolve(), args.candidate.resolve()

def cli(binary, *command):
    return json.loads(subprocess.check_output([binary, "--json", *command]))

with tempfile.TemporaryDirectory(prefix="ravel-audit-", dir=args.tmpdir) as work:
    root = pathlib.Path(work)
    pool = root / "pool"
    repo = root / "repo"
    repo.mkdir()
    cli(baseline, "pool", "init", pool)
    cli(baseline, "--at", repo, "init", "--pool", pool)
    (repo / "kept").write_bytes(b"real retained payload\n")
    cli(baseline, "--at", repo, "add", "kept")
    cli(baseline, "--at", repo, "commit", "-m", "retained", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    for slot in range(args.count):
        shard = pool / "objects" / f"{slot % 256:02x}"
        shard.mkdir(exist_ok=True)
        # Inventory-only names: never referenced or presented as valid encoded objects.
        (shard / f"{slot:062x}").write_bytes(b"x")
    (pool / "objects" / "00" / "not-an-object").write_bytes(b"unrelated")
    first = cli(baseline, "pool", "audit", pool, "--deep")
    assert cli(candidate, "pool", "audit", pool, "--deep") == first
    assert first["audit"]["physical_objects"] == args.count + 3
    assert first["audit"]["retained_objects_observed"] == 3
    assert first["audit"]["unexpected_entries"] == 1

    times = {"baseline": [], "candidate": []}
    for pair in range(args.pairs):
        order = [("baseline", baseline), ("candidate", candidate)]
        if pair % 2:
            order.reverse()
        for name, binary in order:
            cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
            start = time.perf_counter()
            assert cli(binary, "pool", "audit", pool, "--deep") == first
            elapsed = time.perf_counter() - start
            now = resource.getrusage(resource.RUSAGE_CHILDREN)
            times[name].append({"wall_ms": elapsed * 1000,
                "cpu_ms": 1000 * (now.ru_utime + now.ru_stime - cpu.ru_utime - cpu.ru_stime)})
    print(json.dumps({
        "role": "physical loose inventory, synthetic unretained names",
        "objects": first["audit"]["physical_objects"], "pairs": args.pairs,
        "median_ms": {name: {key: statistics.median(row[key] for row in samples)
                            for key in ("wall_ms", "cpu_ms")} for name, samples in times.items()},
        "trials": times,
    }, indent=2))
