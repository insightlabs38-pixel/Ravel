"""Actual isolated compiler DAGs; every timed Run must preserve full receipt and artifacts."""
import argparse
import csv
import hashlib
import json
import pathlib
import resource
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time

p = argparse.ArgumentParser()
p.add_argument("baseline", type=pathlib.Path)
p.add_argument("candidate", type=pathlib.Path)
p.add_argument("scratch", type=pathlib.Path)
p.add_argument("--pairs", type=int, default=6)
p.add_argument("--profile", choices=["chain_and_leaves", "independent", "fork_join"])
p.add_argument("--freeze-profile-control", action="store_true",
    help="use the candidate for both lanes, testing only presence of a stable observed timing profile")
args = p.parse_args()
if not 2 <= args.pairs <= 20:
    p.error("use 2–20 interleaved pairs")
compiler = shutil.which("cc")
if not compiler:
    p.error("a native C compiler is required")
binaries = [args.baseline.resolve(), args.candidate.resolve()]
binary_bytes = [binary.read_bytes() for binary in binaries]
if hashlib.sha256(binary_bytes[0]).digest() == hashlib.sha256(binary_bytes[1]).digest():
    p.error("baseline and candidate must be distinct binary artifacts")
if b"isolated_host_timings" in binary_bytes[0] or b"isolated_host_timings" not in binary_bytes[1]:
    p.error("expected the timing scheduler only in the candidate binary")
for feature in ["signature", "backend"]:
    if (feature.encode() in subprocess.check_output([binaries[0], "--help"])) != (
        feature.encode() in subprocess.check_output([binaries[1], "--help"])
    ):
        p.error("baseline and candidate must use the same build features")
del binary_bytes

def cli(binary, root, *command):
    return json.loads(subprocess.check_output([binary, "--at", root, "--json", *command]))

def source(salt, funcs):
    return "#ifndef RAVEL_NEEDS\n#define RAVEL_NEEDS 0\n#endif\n" + "\n".join(
        f"unsigned fn_{salt}_{n}(unsigned a, volatile unsigned *p) {{ "
        + " ".join(
            f"a = a * {3 + 2 * ((salt + i + n) % 41)}u ^ p[{i % 16}];"
            for i in range(18)
        )
        + " return a; }" for n in range(funcs)
    ) + f"\nunsigned witness_{salt} = RAVEL_NEEDS;\n"

def config(graph, root):
    parts = ["schema=1", "name='compile-work'", "isolated_jobs=2"]
    for salt, (task, size, needs) in enumerate(graph):
        (root / f"{task}.c").write_text(source(salt, size))
        argv = [compiler, "-O2", "-c", f"{task}.c", "-o", f"{task}.o"]
        if needs:
            compile_linked = (r'set -eu; cc="$1"; in="$2"; out="$3"; shift 3; '
                              r'k=$(cksum "$@" | cksum | cut -d " " -f 1); '
                              r'exec "$cc" -O2 -D"RAVEL_NEEDS=${k}u" -c "$in" -o "$out"')
            argv = ["/bin/sh", "-c", compile_linked, "fixture", compiler, f"{task}.c",
                    f"{task}.o", *(dep + ".o" for dep in needs)]
        parts += ["[[tasks]]", f"name={json.dumps(task)}", f"argv={json.dumps(argv)}",
                  f"needs={json.dumps(needs)}", f"outputs={json.dumps([task + '.o'])}"]
    (root / "pipeline.toml").write_text("\n".join(parts) + "\n")

def run(binary, root):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    now = time.perf_counter()
    result = cli(binary, root, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    wall = (time.perf_counter() - now) * 1000
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = (after.ru_stime - before.ru_stime + after.ru_utime - before.ru_utime) * 1000
    assert result["state"] == "succeeded" and result["full_coverage"]
    assert all(task["state"] == "succeeded" for task in result["attempts"])
    artifacts = cli(binary, root, "pipeline", "artifacts", result["id"])["artifacts"]
    exact = sorted((row["task"], row["artifact"]["id"]) for row in artifacts)
    return wall, cpu, exact

writer = csv.writer(sys.stdout)
writer.writerow(["profile", "pair", "variant", "wall_ms", "cpu_ms", "artifacts", "stable_hint"])

def current_hint(root):
    with sqlite3.connect(f"file:{root / '.ravel/runtime/state.sqlite'}?mode=ro", uri=True) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name='isolated_host_timings'").fetchone():
            return False
        record = db.execute("SELECT samples FROM isolated_host_timings").fetchone()
    if not record:
        return False
    samples = json.loads(record[0])
    edge = int(len(samples) == 5)
    return len(samples) >= 3 and all(
        task[-1 - edge] - task[edge] <= max((statistics.median_high(task) + 1) // 2, 25)
        for task in map(sorted, zip(*samples))
    )
graphs = {
    "chain_and_leaves": [("a1", 135, []), ("a2", 135, []), ("z0", 95, []),
        ("z1", 95, ["z0"]), ("z2", 95, ["z1"]), ("z3", 95, ["z2"])],
    "independent": [("a1", 135, []), ("a2", 135, []), ("z0", 95, []), ("z1", 95, [])],
    "fork_join": [("a0", 145, []), ("a1", 95, []), ("z0", 65, []),
        ("z1", 120, ["z0"]), ("z2", 80, ["z0"]), ("z3", 65, ["z1", "z2"])],
}
def frozen_record(root):
    db_path = root / ".ravel/runtime/state.sqlite"
    with sqlite3.connect(db_path) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name='isolated_host_timings'").fetchone():
            return None
        return db.execute("SELECT pipeline,config,samples,updated FROM isolated_host_timings").fetchone()

def select_profile(root, profile):
    db_path = root / ".ravel/runtime/state.sqlite"
    with sqlite3.connect(db_path) as db:
        db.execute("DELETE FROM isolated_host_timings")
        if profile:
            db.execute("INSERT INTO isolated_host_timings VALUES(?,?,?,?)", profile)

for profile, graph in graphs.items():
    if args.profile and args.profile != profile:
        continue
    with tempfile.TemporaryDirectory(prefix="ravel-host-priority-", dir=args.scratch) as root:
        root = pathlib.Path(root)
        config(graph, root)
        cli(binaries[0], root, "init")
        cli(binaries[0], root, "add", "pipeline.toml", *(task + ".c" for task, _, _ in graph))
        cli(binaries[0], root, "commit", "-m", "DAG fixture", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
        _, _, expected = run(binaries[0], root)
        assert len(expected) == len(graph)
        for _ in range(5):
            assert run(binaries[1], root)[2] == expected
        pinned = None
        if args.freeze_profile_control and profile != "independent":
            for _ in range(8):
                if current_hint(root):
                    pinned = frozen_record(root)
                    break
                assert run(binaries[1], root)[2] == expected
            if not pinned:
                raise RuntimeError("no stable real profile for same-binary comparison")
        for pair in range(args.pairs):
            for i in ([0, 1] if pair % 2 == 0 else [1, 0]):
                if pinned:
                    select_profile(root, pinned if i == 1 else None)
                hint = current_hint(root) if i == 1 else False
                binary = binaries[1] if args.freeze_profile_control else binaries[i]
                wall, cpu, actual = run(binary, root)
                assert actual == expected
                label = (["untrained", "fixed_hint"] if args.freeze_profile_control else ["baseline", "candidate"])[i]
                writer.writerow([profile, pair, label,
                    f"{wall:.3f}", f"{cpu:.3f}", len(actual), int(hint)])
