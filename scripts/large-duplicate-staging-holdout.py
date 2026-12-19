#!/usr/bin/env python3
"""Repeat verified local staging against unchanged, mixed and entirely new Blob inputs."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute = (helpers[k] for k in ("argv", "digest", "execute"))
timed = runpy.run_path(str(Path(__file__).with_name("s3-wide-descriptor-holdout.py")))["timed"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "real_archive", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--libc-sync-count", action="store_true")
    parser.add_argument("--real-blobs", action="append", type=Path, default=[])
    parser.add_argument("--small-control-only", action="store_true")
    args = parser.parse_args()
    if args.rounds < 6:
        parser.error("at least six rotated pairs are required")
    old, candidate, real, scratch = (getattr(args, name).resolve()
                                     for name in ("baseline", "candidate", "real_archive", "scratch"))
    print("baseline", digest(old), "candidate", digest(candidate), "real-archive", digest(real),
          file=sys.stderr)
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(("family", "pair", "arm", "source_bytes", "elapsed_ns", "cpu_s",
                   "peak_rss_kib", "entries", "receipt_sha256"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-large-dupes-") as temp:
        root = Path(temp)
        helper = root / "usage"
        subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-o", helper,
                        Path(__file__).with_name("s3-holdout-child-usage.c")], check=True)
        source = root / "source"
        source.mkdir()
        execute(argv(old, source, "init"))
        for family, count, size in (("large", 0 if args.real_blobs else 6, 1 << 20),
                                    ("small", 64, 512)):
            if args.small_control_only and family == "large":
                continue
            folder = source / family
            folder.mkdir()
            for n in range(count):
                (folder / f"item-{n:03}").write_bytes(hashlib.shake_256(
                    f"staging/{family}/{n}".encode()).digest(size + n))
        seen = {digest(real)}
        if not args.small_control_only:
            shutil.copyfile(real, source / "large" / "checked-real-package.tar.gz")
            for n, supplied in enumerate(args.real_blobs):
                supplied = supplied.resolve()
                proof = digest(supplied)
                assert supplied.is_file() and supplied.stat().st_size > 4096 and proof not in seen
                print("supplied", supplied.name, supplied.stat().st_size, proof, file=sys.stderr)
                seen.add(proof)
                shutil.copyfile(supplied, source / "large" / f"native-{n:02}.bin")
        large_count = len(seen) if args.real_blobs else 7
        scopes = ("small",) if args.small_control_only else ("large", "small")
        execute(argv(old, source, "add", "--recursive", *scopes))
        execute(argv(old, source, "commit", "--author-name", "Fixture",
                     "--author-email", "fixture@example.test", "-m", "Keep all old physical inputs"))
        archive = root / "stock.bundle"
        execute(argv(old, source, "bundle", "write", "--into", archive))

        def next_fixture(folder, changed):
            trial = root / "trial"
            execute(argv(old, root, "bundle", "restore", archive, "--into", trial))
            targets = shutil.copytree(source / folder, trial / folder)
            inputs = sorted(targets.iterdir())
            for path in inputs[:changed]:
                with path.open("r+b") as f:
                    f.seek(-1, 2)
                    original = f.read(1)
                    f.seek(-1, 2)
                    f.write(bytes([original[0] ^ 0x3A]))
            return trial, inputs

        for family, folder, changed in (
            ("small-same", "small", 0),
            ("large-same", "large", 0),
            ("large-mixed", "large", large_count // 2),
            ("large-new", "large", large_count),
        ):
            if args.small_control_only and family != "small-same":
                continue
            reference = None
            for pair in range(args.rounds):
                order = (("stock", old), ("candidate", candidate))
                for arm, exe in order if pair % 2 == 0 else order[::-1]:
                    trial, inputs = next_fixture(folder, changed)
                    command = argv(exe, trial, "add", "--recursive", folder)
                    result, ns, cpu, rss = timed(helper, command)
                    assert len(result["staged"]) == len(inputs)
                    if reference is None:
                        reference = result
                    assert result == reference
                    proof = hashlib.sha256("\n".join(
                        f'{row["path"]} {row["object"]}' for row in result["staged"]
                    ).encode()).hexdigest()
                    rows.writerow((family, pair + 1, arm, sum(path.stat().st_size for path in inputs),
                                   ns, cpu, rss, len(inputs), proof))
                    sys.stdout.flush()
                    if pair in (0, args.rounds-1):
                        execute(argv(exe, trial, "verify", "--deep"))
                    shutil.rmtree(trial)
        if args.libc_sync_count and not args.small_control_only:
            # Separate diagnostic runs: the normal timings have no preload.
            counter = root / "sync-observer.so"
            subprocess.run(["cc", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIC", "-shared",
                            "-o", counter, Path(__file__).with_name("ravel-fsync-count.c"), "-ldl"],
                           check=True)
            for arm, exe in (("stock", old), ("candidate", candidate)):
                trial, _ = next_fixture("large", 0)
                run = subprocess.run(argv(exe, trial, "add", "--recursive", "large"),
                                     env={**os.environ, "LD_PRELOAD": str(counter)},
                                     capture_output=True, text=True, check=True)
                line, = [line for line in run.stderr.splitlines() if line.startswith("ravel-libc-sync")]
                print(arm, line, file=sys.stderr)
                shutil.rmtree(trial)



if __name__ == "__main__":
    main()
