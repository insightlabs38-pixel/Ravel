#!/usr/bin/env python3
"""Compare native loose and live indexed Blob layouts on disposable Linux fixtures."""
import argparse
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import random
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import time

REVISIONS = (
    "d96ffed4fcfb5a5a4bff66e558544f3b4bfe43cec3031fe289372413437e41b6",
    "a83d3a96c4d9dcab6cb8037df7bf56c9ffeadbacfad01f6399c321d1bc644621",
    "952101caa405a73f170b39bf7e3b987dc38bb8d13b3e9244f395ddc817a42dfa",
)


def native(binary, directory, *args):
    command = [str(binary), "--json", "--at", str(directory), *args]
    return json.loads(subprocess.check_output(command))


def install_history(binary, root, git_root, mixed):
    root.mkdir()
    native(binary, root, "init")
    for index, revision in enumerate(REVISIONS):
        destination = root / f"rev{index}"
        destination.mkdir()
        data = subprocess.check_output(["git", "-C", str(git_root), "archive", revision, "src", "tests"])
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            archive.extractall(destination, filter="data")
        files = sorted(str(path.relative_to(root)) for path in destination.rglob("*") if path.is_file())
        native(binary, root, "add", *files)
        native(binary, root, "commit", "-m", revision, "--author-name", "Pack Fixture", "--author-email", "pack@example.test")
    if mixed:
        control = root / "control"
        control.mkdir()
        rng = random.Random(13127531)
        for index in range(512):
            (control / f"small-{index}").write_bytes(rng.randbytes(256 + index % 113))
        for index in range(4):
            (control / f"large-{index}").write_bytes(rng.randbytes((4 << 20) + index))
        native(binary, root, "add", *sorted(str(p.relative_to(root)) for p in control.iterdir()))
        native(binary, root, "commit", "-m", "Mixed binary controls", "--author-name", "Pack Fixture", "--author-email", "pack@example.test")


def blob_ids(raw):
    with raw.open("rb") as pack:
        assert pack.read(8) == b"RVPK\0\x01\0\0"
        count = struct.unpack("<I", pack.read(4))[0]
        pack.seek(-8, os.SEEK_END)
        index = struct.unpack("<Q", pack.read(8))[0]
        assert index + 40 * count + 40 == raw.stat().st_size
        pack.seek(index)
        return [pack.read(40)[:32].hex() for _ in range(count)]


def allocated(root):
    return sum(path.stat().st_blocks * 512 for path in [root, *root.rglob("*")])


def tree_digest(path):
    digest = hashlib.sha256()
    for file in sorted(path.rglob("*")):
        if file.is_file():
            digest.update(str(file.relative_to(path)).encode() + b"\0")
            with file.open("rb") as source:
                digest.update(hashlib.file_digest(source, "sha256").digest())
    return digest.hexdigest()


def measure(call):
    start = time.perf_counter_ns()
    result = call()
    return round((time.perf_counter_ns() - start) / 1_000_000, 3), result


def run(args, writer, family):
    with tempfile.TemporaryDirectory(prefix="ravel-livepack-", dir=args.scratch) as workdir:
        root = Path(workdir)
        loose, packed = root / "loose", root / "packed"
        install_history(args.binary, loose, args.git_root, family == "mixed")
        shutil.copytree(loose, packed)
        raw = root / "archive.pack"
        native(args.binary, loose, "pack", "from-revision", "--into", str(raw))
        ms_attach, attach = measure(lambda: native(args.binary, packed, "pack", "attach", str(raw)))
        ids = blob_ids(raw)
        assert attach["attachment"]["entries"] == len(ids)

        # Only owned throwaway paths inside this process's TemporaryDirectory.
        # There is deliberately no production Ravel command to do this.
        packed_pool = packed / ".ravel/pool"
        for object_id in ids:
            (packed_pool / "objects" / object_id[:2] / object_id[2:]).unlink()
        for bucket in (packed_pool / "objects").iterdir():
            if bucket.is_dir() and not any(bucket.iterdir()):
                bucket.rmdir()

        pools = {
            "loose": (loose, allocated(loose / ".ravel/pool")),
            "packed": (packed, allocated(packed_pool)),
        }
        for round_id in range(args.rounds):
            order = ["loose", "packed"] if round_id % 2 == 0 else ["packed", "loose"]
            reference = None
            for mode in order:
                repo, bytes_allocated = pools[mode]
                out = root / f"{mode}-{round_id}"
                data = out.with_suffix(".bundle")
                v_ms, v = measure(lambda: native(args.binary, repo, "verify", "--deep"))
                bundle_ms, _ = measure(lambda: native(args.binary, repo, "bundle", "write", "--into", str(data)))
                tree_ms, _ = measure(lambda: native(args.binary, repo, "materialize", "--into", str(out)))
                with data.open("rb") as file:
                    receipt = (v, hashlib.file_digest(file, "sha256").hexdigest(), tree_digest(out))
                if reference is None:
                    reference = receipt
                else:
                    assert receipt == reference, "logical verification, exact bundle, or checkout diverged"
                writer.writerow((family, round_id, mode, len(ids), bytes_allocated, ms_attach,
                                 v_ms, bundle_ms, tree_ms, receipt[1], receipt[2]))
                shutil.rmtree(out)
                data.unlink()
            sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("git_root", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("scratch", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("require at least two alternating rounds")
    writer = csv.writer(sys.stdout)
    writer.writerow(("family", "round", "layout", "blob_records", "device_allocation", "attach_ms",
                     "deep_verify_ms", "bundle_ms", "materialize_ms", "bundle_sha256", "tree_sha256"))
    for family in ("ravel-history", "mixed"):
        run(args, writer, family)


if __name__ == "__main__":
    main()
