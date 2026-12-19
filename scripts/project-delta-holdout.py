#!/usr/bin/env python3
"""Interleave exact Project backup or recovery paths on a named filesystem."""
import argparse
import csv
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time


def compare(binary, directory, rounds, files, size, changed, report, restoring, baseline=None):
    with tempfile.TemporaryDirectory(dir=directory) as temporary:
        root = pathlib.Path(temporary)

        def run(at, *args, using=binary):
            stdout = subprocess.check_output(
                [using, "--json", "--at", str(at), *map(str, args)]
            )
            return json.loads(stdout)

        repo, lib, project = (root / name for name in ("repo", "lib", "project"))
        for native in (repo, lib):
            native.mkdir()
            run(native, "init")
        project.mkdir()
        names = [f"f{i:05}" for i in range(files)]

        def record(path, names, message):
            run(path, "add", *names)
            run(
                path, "commit", "-m", message,
                "--author-name", "Backup Fixture", "--author-email", "fixture@example.test",
            )

        for i, name in enumerate(names):
            (repo / name).write_bytes(hashlib.shake_256(str(i).encode()).digest(size))
        record(repo, names, "known files")
        (lib / "stable").write_text("independent pinned library\n", encoding="utf-8")
        record(lib, ["stable"], "retained component")
        run(project, "project", "init", "backup-holdout")
        for native in (repo, lib):
            run(project, "project", "component", "add", native.name, "--repo", native, "--mount", native.name)
        first = run(project, "project", "snapshot", "create")["snapshot"]["id"]
        base = root / "base.ravel"
        run(project, "project", "bundle-refs", "--into", base)
        for name in names[:changed]:
            (repo / name).write_bytes(hashlib.shake_256(("new:" + name).encode()).digest(size))
        record(repo, names[:changed], "changed files")
        run(project, "project", "snapshot", "create", "--pin", "repo=@")
        run(project, "project", "snapshot", "fork", "old", "--from", first)

        def exercise(direct, keep=False):
            target = root / "target.ravel"
            delta = root / ("live.delta" if direct else "file.delta")
            start = time.perf_counter_ns()
            if direct:
                receipt = run(project, "project", "bundle-delta-live", base, "--into", delta)
                assert not target.exists()
            else:
                run(project, "project", "bundle-refs", "--into", target)
                receipt = run(project, "project", "bundle-delta", base, target, "--into", delta)
            elapsed = (time.perf_counter_ns() - start) // 1000
            info = receipt["delta"]
            bytes_out = delta.stat().st_size
            if not keep:
                delta.unlink()
                if not direct:
                    target.unlink()
            return elapsed, info["target_digest"], info["target_bytes"], bytes_out

        if not restoring:
            for n in range(rounds):
                if n % 2:
                    direct, old = exercise(True), exercise(False)
                else:
                    old, direct = exercise(False), exercise(True)
                assert old[1:3] == direct[1:3]
                report.writerow((files, size, changed, n, old[0], direct[0], *old[2:], direct[3]))

        direct, old = exercise(True, keep=True), exercise(False, keep=True)
        assert direct[1:3] == old[1:3]
        for source in (repo, lib, project):
            source.rename(source.with_suffix(".offline"))
        expanded = root / "expanded.ravel"
        run(root, "project", "expand-bundle", base, root / "live.delta", "--into", expanded)
        with expanded.open("rb") as a, (root / "target.ravel").open("rb") as b:
            while chunk := a.read(1 << 20):
                assert chunk == b.read(1 << 20)
            assert not b.read(1)
        verified = run(root, "project", "verify-bundle-refs", expanded, "--scratch", root)
        expanded.unlink()

        def recover(direct, using=binary):
            delta = root / "live.delta"
            dest = root / "recovered"
            start = time.perf_counter_ns()
            if direct:
                receipt = run(root, "project", "restore-refs", delta, "--base", base, "--into", dest, using=using)
            else:
                run(root, "project", "expand-bundle", base, delta, "--into", expanded)
                receipt = run(root, "project", "restore-refs", expanded, "--into", dest)
            elapsed = (time.perf_counter_ns() - start) // 1000
            assert receipt == verified
            assert run(dest, "project", "doctor", "--all-refs", "--deep")["verification"]["refs"] == receipt["exchange"]["refs"]
            assert expanded.exists() == (not direct)
            if not direct:
                expanded.unlink()
            shutil.rmtree(dest)
            return elapsed

        if restoring:
            def old_route():
                return recover(True, using=baseline) if baseline is not None else recover(False)

            old_route()
            recover(True)
            for n in range(rounds):
                if n % 2:
                    direct, old = recover(True), old_route()
                else:
                    old, direct = old_route(), recover(True)
                report.writerow((files, size, changed, n, old, direct, (root / "target.ravel").stat().st_size))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("scratch", type=pathlib.Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--restore", action="store_true", help="compare restoring instead of creating")
    parser.add_argument("--baseline", type=pathlib.Path, help="compare both binaries using direct restore (--restore only)")
    options = parser.parse_args()
    if options.baseline is not None and not options.restore:
        parser.error("--baseline requires --restore")
    if not 1 <= options.rounds <= 30:
        parser.error("--rounds must be between 1 and 30")
    report = csv.writer(sys.stdout, lineterminator="\n")
    columns = ("files", "bytes_per_file", "changed", "round")
    if options.baseline is not None:
        report.writerow((*columns, "old_direct_restore_us", "new_direct_restore_us", "full_bytes"))
    elif options.restore:
        report.writerow((*columns, "expand_then_restore_us", "direct_restore_us", "full_bytes"))
    else:
        report.writerow((*columns, "full_then_delta_us", "direct_delta_us", "full_bytes", "file_delta_bytes", "live_delta_bytes"))
    for files, size, changed in ((64, 1 << 20, 1), (1024, 4096, 8), (32, 1 << 20, 32)):
        baseline = options.baseline.resolve(strict=True) if options.baseline else None
        compare(options.binary.resolve(strict=True), options.scratch, options.rounds, files, size, changed, report, options.restore, baseline)


if __name__ == "__main__":
    main()
