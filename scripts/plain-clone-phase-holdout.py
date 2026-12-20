#!/usr/bin/env python3
"""Compare matched packed or ordinary clones with exact publication."""
import csv
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time

stock, trial, source, ripgrep, scratch, meter = (
    Path(path).resolve(strict=True) for path in sys.argv[1:7]
)
pairs = int(sys.argv[7])
phase_output = Path(sys.argv[8]).open("x", encoding="utf-8")
assert stock == trial
sys.argv.pop(8)
controls = "--settled" in sys.argv[8:]
ordinary = "--ordinary" in sys.argv[8:]
reverse = "--reverse-first" in sys.argv[8:]
flags = () if ordinary else ("--packed",)
selected = {arg for arg in sys.argv[8:] if arg not in ("--settled", "--ordinary", "--reverse-first")} or {"ravel", "ripgrep", "large", "tiny"}


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


binaries = (digest(stock), digest(trial))
assert binaries[0] == binaries[1]
print("binaries", *binaries, file=sys.stderr)


def call(tool, at, *args, metered=False, error=False, phases=None):
    argv = [tool, "--json", "--at", at, *args]
    if metered:
        argv.insert(0, meter)
    start = time.perf_counter_ns()
    env = os.environ.copy()
    env.pop("RAVEL_MEASURE_PLAIN_CLONE",None)
    if phases is not None:
        env["RAVEL_MEASURE_PLAIN_CLONE"]="1"
    p = subprocess.run(argv, capture_output=True, text=True, env=env)
    elapsed = time.perf_counter_ns() - start
    if error:
        assert p.returncode, (args, p.stdout)
        return p.stderr
    assert p.returncode == 0, (args, p.stderr)
    decoded = json.loads(p.stdout)
    if not metered:
        return decoded
    out = [line for line in p.stderr.splitlines() if line.startswith("ravel-holdout-usage:")]
    assert len(out) == 1, p.stderr
    _, rss, cpu = out[0].split(":")
    if phases is not None:
        captured = {}
        for line in p.stderr.splitlines():
            if not line.startswith("ravel-clone-phase:"):
                continue
            _, name, nanoseconds = line.split(":")
            assert name not in captured
            captured[name] = int(nanoseconds)
        expected = {
            "remote_ref_and_scratch", "source_inventory", "copy_objects_and_flush",
            "destination_shallow_inventory", "initial_ref_deep_verify_and_commit",
            "repo_initialization_total", "full_worktree_materialization",
            "metadata_move_and_directory_barrier", "outer_publication_and_barriers",
        }
        assert set(captured)==expected,captured
        reported = sum(ns for name,ns in captured.items() if name !="repo_initialization_total")
        assert reported <= elapsed,(captured,elapsed)
        label, pair, order = phases
        phase_output.write(json.dumps({"family":label,"pair":pair,"order":order,
                                      "clone_wall_ns":elapsed,"phases_ns":captured},sort_keys=True)+"\n")
        phase_output.flush()
    return decoded, elapsed, float(cpu), int(rss)


def working(root):
    rows = []
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root)
        if ".ravel" in name.parts:
            continue
        if path.is_symlink():
            rows.append((str(name), "link", path.readlink().as_posix()))
        elif path.is_file():
            rows.append((str(name), bool(path.stat().st_mode & stat.S_IXUSR), digest(path)))
    return rows


def allocated(root):
    return sum(p.lstat().st_blocks * 512 for p in root.rglob("*"))


def storage_profile(receipt, location, label, expected):
    if ordinary:
        assert "metadata_pack" not in receipt and "pack" not in receipt
        with sqlite3.connect((location / ".ravel/state.sqlite").as_uri() + "?mode=ro", uri=True) as db:
            [floor] = db.execute("PRAGMA user_version").fetchone()
        return floor, 0
    grouped = label in ("ravel", "ripgrep")
    floor = 18 if grouped else 17
    assert receipt["minimum_repository_schema"] == floor
    meta = receipt.get("metadata_pack")
    assert (meta is not None) == grouped
    if grouped:
        assert meta["records"] == expected["commits"] + expected["trees"] + expected["tags"]
        assert meta["bytes"] == (location / ".ravel/pool/objects/metadata-v1.pack").stat().st_size
    return floor, meta["bytes"] if meta else 0


def commit(tool, at, name, payload):
    (at / name).write_bytes(payload)
    call(tool, at, "add", name)
    return call(tool, at, "commit", "-m", "fixture", "--author-name", "Fixture",
                "--author-email", "fixture@example.test")["commit"]


out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("fixture", "pair", "order", "arm", "kind", "wall_ns", "cpu_s", "rss_kib",
              "pool_alloc_bytes", "repository_alloc_bytes", "transfer_bytes", "commit",
              "metadata_group_bytes", "objects", "schema_floor"))
for label, origin, branch, pin in (
    ("ravel", source, "develop", "71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9"),
    ("ripgrep", ripgrep, "compat-holdout", "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"),
    ("large", None, None, None),
    ("tiny", None, None, None),
):
    if label not in selected:
        continue
    with tempfile.TemporaryDirectory(dir=scratch, prefix="grouped-clones-") as tmp:
        top = Path(tmp)
        imported, donor, remote = (top / name for name in ("source", "donor.git", "remote"))
        if origin is not None:
            subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-tags",
                            "--no-local", "-b", branch, origin, donor], check=True)
            chosen = pin
            if label == "ripgrep":
                # That real history's tip has a symbolic link. Ravel can
                # retain it in history but cannot materialize it. Add one
                # deterministic ordinary fixture commit to the private donor;
                # both clients clone the identical bridge-free working tip
                # and retain the complete original 290-commit history.
                env = dict(os.environ, GIT_INDEX_FILE=str(top / "fixture.index"),
                           GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.test",
                           GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.test",
                           GIT_AUTHOR_DATE="2026-12-19T18:00:00Z",
                           GIT_COMMITTER_DATE="2026-12-19T18:00:00Z")
                prefix = ["git", "-C", donor]
                inventory = subprocess.check_output([*prefix, "ls-tree", "-rz", pin])
                links = [r.split(b"\t", 1)[1].decode("utf-8") for r in inventory.split(b"\0")
                         if r.startswith(b"120000 ")]
                assert links == ["HomebrewFormula"], links
                subprocess.run([*prefix, "read-tree", pin], env=env, check=True)
                deleted = b"".join(b"0 " + b"0" * len(pin) + b"\t" + link.encode() + b"\n"
                                   for link in links)
                subprocess.run([*prefix, "update-index", "--index-info"], input=deleted,
                               env=env, check=True)
                tree_id = subprocess.check_output([*prefix, "write-tree"], env=env).decode().strip()
                chosen = subprocess.check_output([*prefix, "commit-tree", tree_id, "-p", pin],
                                                 input=b"portable tip for exact clone holdout\n",
                                                 env=env).decode().strip()
                print("ripgrep exact original and portable fixture pins", pin, chosen, file=sys.stderr)
            subprocess.run(["git", "-C", donor, "update-ref", f"refs/heads/{branch}", chosen], check=True)
            call(stock, top, "git", "import", donor, "--branch", branch, "--checkout", "--into", imported)
            shutil.rmtree(donor)
        else:
            imported.mkdir()
            call(stock, imported, "init")
            if label == "large":
                unit = hashlib.shake_256(b"opaque native clone fixture").digest(1 << 20)
                with (imported / "large.bin").open("wb") as out_blob:
                    for _ in range(72):
                        out_blob.write(unit)
                call(stock, imported, "add", "large.bin")
                call(stock, imported, "commit", "-m", "72 MiB fixture", "--author-name", "Fixture",
                     "--author-email", "fixture@example.test")
            else:
                commit(stock, imported, "one", b"exact tiny receiver\n")
        tip = call(stock, imported, "show", "@")["id"]
        expected = working(imported)
        expected_inventory = call(stock, imported, "verify", "--deep")["verification"]["objects"]
        call(stock, top, "remote", "init", remote)
        pushed = call(stock, imported, "remote", "push", remote)["transfer"]
        assert pushed["commit"] == tip
        shutil.rmtree(imported)
        if controls:
            receiver = top / "same-receiver"
            full = call(stock, top, "remote", "clone", remote, "--expect-head", tip, *flags,
                        "--into", receiver)
            assert working(receiver) == expected
            assert call(stock, receiver, "verify", "--deep")["verification"]["objects"] == expected_inventory
            floor, packed_bytes = storage_profile(full, receiver, label, expected_inventory)
            for action, arguments in (("point", ("show", "@")), ("deep", ("verify", "--deep"))):
                previous = call(stock, receiver, *arguments)
                assert call(trial, receiver, *arguments) == previous
                for pair in range(1, pairs + 1):
                    arms = (("uninstrumented", stock), ("instrumented", trial))
                    if (pair % 2 == 0) ^ reverse:
                        arms = arms[::-1]
                    for order, (arm, tool) in enumerate(arms, 1):
                        got, wall, cpu, rss = call(tool, receiver, *arguments, metered=True)
                        assert got == previous
                        out.writerow((label, pair, order, arm, f"settled-{action}", wall,
                                      f"{cpu:.6f}", rss, allocated(receiver / ".ravel/pool/objects"),
                                      allocated(receiver / ".ravel"), full["transfer"]["payload_bytes"],
                                      tip, packed_bytes, full["transfer"]["objects"], floor))
                        sys.stdout.flush()
            continue
        for pair in range(1, pairs + 1):
            arms = (("uninstrumented", stock), ("instrumented", trial))
            if (pair % 2 == 0) ^ reverse:
                arms = arms[::-1]
            reference = None
            for order, (arm, tool) in enumerate(arms, 1):
                target = top / f"clone-{pair}-{arm}"
                receipt, elapsed, cpu, rss = call(
                    tool, top, "remote", "clone", remote, "--expect-head", tip, *flags,
                    "--into", target, metered=True,
                    phases=(label,pair,order) if arm=="instrumented" else None,
                )
                transfer = receipt["transfer"]
                assert transfer["commit"] == tip
                assert transfer["objects"] == sum(expected_inventory.values())
                assert transfer["payload_bytes"] == pushed["payload_bytes"]
                assert reference in (None, transfer)
                reference = transfer
                floor, packed_bytes = storage_profile(receipt, target, label, expected_inventory)
                pool_location = target / ".ravel/pool/objects"
                pool = allocated(pool_location)
                all_metadata = allocated(target / ".ravel")
                tail = (pool, all_metadata, transfer["payload_bytes"], tip,
                        packed_bytes, transfer["objects"], floor)
                out.writerow((label, pair, order, arm, "clone", elapsed, f"{cpu:.6f}", rss, *tail))
                point, elapsed, cpu, rss = call(tool, target, "show", "@", metered=True)
                assert point["id"] == tip
                out.writerow((label, pair, order, arm, "point", elapsed, f"{cpu:.6f}", rss, *tail))
                verify, elapsed, cpu, rss = call(tool, target, "verify", "--deep", metered=True)
                assert verify["verification"]["objects"] == expected_inventory
                out.writerow((label, pair, order, arm, "deep", elapsed, f"{cpu:.6f}", rss, *tail))
                assert working(target) == expected
                shutil.rmtree(target)
                sys.stdout.flush()
