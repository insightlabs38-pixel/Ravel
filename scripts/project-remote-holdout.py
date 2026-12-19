#!/usr/bin/env python3
"""Physical exact-project REMOTE comparison on fresh native directories."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def run(exe, cwd, *args):
    cmd = [exe, "--json", "--at", cwd, *args]
    output = subprocess.run(cmd, capture_output=True)
    if output.returncode:
        raise RuntimeError(f"{cmd!r}: {output.stderr.decode(errors='replace')}")
    return json.loads(output.stdout)


def write(root, name, data):
    (root / name).write_bytes(data)


def commit(exe, root, path):
    run(exe, root, "add", path)
    run(exe, root, "commit", "-m", f"native fixture {path}", "--author-name",
        "Fixture", "--author-email", "fixture@example.test")


def seed(exe, root, shared):
    root.mkdir()
    project = root / "project"
    project.mkdir()
    run(exe, project, "project", "init", "remote-holdout")
    for label in ("app", "library", "assets"):
        component = root / label
        component.mkdir()
        run(exe, component, "init")
        family = "shared-input" if shared else label
        fixture = hashlib.shake_256(family.encode()).digest(12 * 1024 * 1024)
        write(component, "input", fixture)
        commit(exe, component, "input")
        run(exe, project, "project", "component", "add", label,
            "--repo", component, "--mount", label)
    base = run(exe, project, "project", "snapshot", "create")["snapshot"]["id"]
    edited = 2048 if shared else 2 * 1024 * 1024
    write(root / "app", "changed", hashlib.shake_256(b"real sparse edit").digest(edited))
    commit(exe, root / "app", "changed")
    next_id = run(exe, project, "project", "snapshot", "create", "--pin",
                  "app=@")["snapshot"]["id"]
    assert base != next_id
    return project, base, next_id


def allocated(root):
    seen = set()
    size = 0
    for path in (root, *root.rglob("*")):
        meta = path.lstat()
        key = (meta.st_dev, meta.st_ino)
        if key not in seen:
            size += meta.st_blocks * 512
            seen.add(key)
    return size


def compare(executables, scratch, rounds):
    fields = ("family", "round", "variant", "initial_ms", "update_ms", "clone_ms",
              "initial_allocated", "updated_allocated", "copied_records", "copied_bytes",
              "reused_records", "reused_bytes")
    writer = csv.writer(sys.stdout)
    writer.writerow(fields)
    with tempfile.TemporaryDirectory(prefix="ravel-project-remote-", dir=scratch) as temp:
        root = Path(temp)
        baseline = executables["archive"]
        for label, shared in (("shared-sparse", True), ("disjoint-dense", False)):
            project, old, new = seed(baseline, root / label, shared)
            expected = {}
            for index in range(rounds):
                order = list(executables)[::1 if index % 2 == 0 else -1]
                for variant in order:
                    exe = executables[variant]
                    with tempfile.TemporaryDirectory(prefix="pair-", dir=root) as pair:
                        remote = Path(pair) / "remote"
                        into = Path(pair) / "restored"
                        run(baseline, project, "remote", "init", remote)

                        def measure(operation, *args):
                            start = time.perf_counter_ns()
                            receipt = run(exe, project, *args)["project_transfer"]
                            elapsed = (time.perf_counter_ns() - start) / 1e6
                            stable = {k: v for k, v in receipt.items() if k != "object_transfer"}
                            if stable != expected.setdefault(operation, stable):
                                raise RuntimeError(f"{label}/{operation}: exact receipt differs")
                            return receipt, f"{elapsed:.3f}"

                        initial, first = measure("initial", "remote", "project-push",
                                                 remote, "--from", old)
                        initial_size = allocated(remote)
                        update, second = measure("update", "remote", "project-push", remote,
                                                 "--from", new, "--expect", old)
                        updated_size = allocated(remote)
                        restored, third = measure("clone", "remote", "project-clone", remote,
                                                  "--project", initial["project"], "--into", into)
                        proof = run(exe, into, "project", "doctor", "--all-refs", "--deep")
                        if proof["verification"]["refs"]["main"] != new or restored["snapshot"] != new:
                            raise RuntimeError("restored Project did not verify at the exact update")
                        metrics = update.get("object_transfer", {})
                        writer.writerow((label, index + 1, variant, first, second, third,
                                         initial_size, updated_size,
                                         metrics.get("copied_records", ""),
                                         metrics.get("copied_bytes", ""),
                                         metrics.get("verified_reused_records", ""),
                                         metrics.get("verified_reused_bytes", "")))
                        sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("object_bank", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("at least two alternating rounds are required")
    compare({"archive": args.archive.resolve(), "object-bank": args.object_bank.resolve()},
            args.scratch.resolve(), args.rounds)


if __name__ == "__main__":
    main()
