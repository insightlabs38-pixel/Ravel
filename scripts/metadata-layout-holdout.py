#!/usr/bin/env python3
"""Measure two disposable wire layouts; never attach either to a Ravel pool."""
import argparse
import bisect
import csv
from contextlib import closing
from hashlib import sha256
from itertools import permutations
import json
import os
from pathlib import Path
import random
import re
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
for name in ("ravel", "git_source", "scratch"):
    p.add_argument(name, type=lambda x: Path(x).resolve(strict=True))
p.add_argument("branch")
p.add_argument("pin")
p.add_argument("label")
p.add_argument("--rounds", type=int, default=6)
a = p.parse_args()
if a.rounds < 1:
    p.error("rounds must be positive")


def checked(*cmd):
    return subprocess.check_output([str(x) for x in cmd], stderr=subprocess.PIPE)


def cli(at, *tail):
    return json.loads(checked(a.ravel, "--json", "--at", at, *tail))


def synced(f):
    f.flush()
    os.fsync(f.fileno())


def allocated(path):
    return path.stat().st_blocks * 512


def timed(work):
    wall, cpu = time.monotonic_ns(), time.process_time_ns()
    value = work()
    return value, time.monotonic_ns() - wall, time.process_time_ns() - cpu


def inventory(root):
    objects = root / ".ravel/pool/objects"
    rows = {}
    count = [0] * 5
    for shard in sorted(objects.iterdir()):
        if not re.fullmatch("[0-9a-f]{2}", shard.name):
            continue
        assert shard.is_dir() and not shard.is_symlink(), shard
        for path in sorted(shard.iterdir()):
            if not re.fullmatch("[0-9a-f]{62}", path.name):
                continue
            assert path.is_file() and not path.is_symlink(), path
            with path.open("rb") as stream:
                raw = stream.read(24)
                assert raw[:6] == b"RVOB\x01\x00", path
                kind = raw[6]
                assert kind in (1, 2, 3, 4)
                count[kind] += 1
                if kind == 1:
                    continue
                assert 24 <= path.stat().st_size <= (64 << 20) + 24
                payload = raw + stream.read()
            assert len(payload) == 24 + int.from_bytes(raw[16:24], "little")
            rows[bytes.fromhex(shard.name + path.name)] = (
                path, len(payload), sha256(payload).digest(), kind
            )
    return rows, dict(zip(("blobs", "trees", "commits", "tags"), count[1:]))


INDEX = struct.Struct("<32sQI")


def flat_build(rows, data, index):
    with data.open("xb") as dst, index.open("xb") as ix:
        for ident, (path, length, expected, _) in rows.items():
            record = path.read_bytes()
            assert len(record) == length and sha256(record).digest() == expected
            ix.write(INDEX.pack(ident, dst.tell(), length))
            dst.write(record)
        synced(dst)
        synced(ix)


def sqlite_build(rows, path):
    with closing(sqlite3.connect(path)) as db:
        db.execute("PRAGMA page_size=4096")
        db.execute("PRAGMA synchronous=FULL")
        db.execute("CREATE TABLE records(id BLOB PRIMARY KEY CHECK(length(id)=32), "
                   "wire BLOB NOT NULL) WITHOUT ROWID, STRICT")
        with db:
            for ident, (src, length, expected, _) in rows.items():
                record = src.read_bytes()
                assert len(record) == length and sha256(record).digest() == expected
                db.execute("INSERT INTO records VALUES(?,?)", (ident, record))
        assert db.execute("PRAGMA quick_check").fetchall() == [("ok",)]
    assert not any(path.with_name(path.name + ext).exists() for ext in ("-journal", "-wal", "-shm"))
    with path.open("rb") as f:
        os.fsync(f.fileno())


def read_verified(order, rows, read):
    inventory_hash = sha256()
    size = 0
    for ident in order:
        _, length, expected, _ = rows[ident]
        payload = read(ident)
        actual = sha256(payload).digest()
        assert len(payload) == length and actual == expected, ident.hex()
        inventory_hash.update(ident + actual)
        size += length
    return size, inventory_hash.hexdigest()


def read_loose(rows, order):
    return read_verified(order, rows, lambda ident: rows[ident][0].read_bytes())


def read_flat(rows, order, data, index):
    if len(order) <= 16:
        with data.open("rb") as f, index.open("rb") as ix:
            assert os.fstat(ix.fileno()).st_size == len(rows) * INDEX.size
            size = os.fstat(f.fileno()).st_size

            def point(ident):
                low, high = 0, len(rows)
                while low < high:
                    mid = (low + high) // 2
                    key, offset, length = INDEX.unpack(os.pread(
                        ix.fileno(), INDEX.size, mid * INDEX.size
                    ))
                    if key < ident:
                        low = mid + 1
                    elif key > ident:
                        high = mid
                    else:
                        assert 24 <= length and offset + length <= size
                        return os.pread(f.fileno(), length, offset)
                raise AssertionError(f"missing checked wire entry {ident.hex()}")

            return read_verified(order, rows, point)
    wire = index.read_bytes()
    keys, coords = [], []
    end = 0
    for key, offset, length in INDEX.iter_unpack(wire):
        assert offset == end and length >= 24 and (not keys or keys[-1] < key)
        keys.append(key)
        coords.append((offset, length))
        end += length
    with data.open("rb") as f:
        assert len(keys) == len(rows) and end == os.fstat(f.fileno()).st_size

        def row(ident):
            i = bisect.bisect_left(keys, ident)
            assert i < len(keys) and keys[i] == ident
            offset, length = coords[i]
            return os.pread(f.fileno(), length, offset)

        return read_verified(order, rows, row)


def read_sqlite(rows, order, path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        return read_verified(order, rows, lambda ident: db.execute(
            "SELECT wire FROM records WHERE id=?", (ident,)
        ).fetchone()[0])


with tempfile.TemporaryDirectory(dir=a.scratch, prefix="native-metadata-layout-") as temp:
    top = Path(temp)
    donor, source = top / "donor.git", top / "native"
    if a.label == "tiny":
        source.mkdir()
        cli(source, "init")
        (source / "one").write_text("one ordinary file\n")
        cli(source, "add", "one")
        cli(source, "commit", "-m", "tiny control", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
    else:
        checked("git", "clone", "-q", "--bare", "--single-branch", "--no-local", "--no-tags",
                "-b", a.branch, a.git_source, donor)
        checked("git", "-C", donor, "update-ref", f"refs/heads/{a.branch}", a.pin)
        cli(top, "git", "import", donor, "--branch", a.branch, "--into", source)
    proof = cli(source, "verify", "--deep")["verification"]["objects"]
    rows, count = inventory(source)
    assert count == {key: proof[key] for key in count}, (count, proof)
    ids = list(rows)
    assert ids == sorted(ids) and ids
    shuffled = random.Random(17041).sample(ids, len(ids))
    hot_ids = shuffled[:min(32, len(ids))]
    hot = hot_ids * max(1, 768 // len(hot_ids))
    point = [shuffled[0]]
    data, index, db = top / "metadata.records", top / "metadata.index", top / "metadata.sqlite"
    _, flat_wall, flat_cpu = timed(lambda: flat_build(rows, data, index))
    _, db_wall, db_cpu = timed(lambda: sqlite_build(rows, db))
    fd = os.open(top, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    logical = sum(row[1] for row in rows.values())
    layout = {
        "loose": (logical, sum(allocated(row[0]) for row in rows.values()), "", ""),
        "flat": (data.stat().st_size + index.stat().st_size, allocated(data) + allocated(index),
                 flat_wall, flat_cpu),
        "sqlite": (db.stat().st_size, allocated(db), db_wall, db_cpu),
    }
    variants = {
        "loose": lambda order: read_loose(rows, order),
        "flat": lambda order: read_flat(rows, order, data, index),
        "sqlite": lambda order: read_sqlite(rows, order, db),
    }
    print(json.dumps({"label": a.label, "pin": a.pin, "git": checked("git", "--version").decode().strip(),
                      "source_counts": count, "sqlite_version": sqlite3.sqlite_version,
                      "source_metadata_wire_bytes": logical, "layout": layout,
                      "ravel": sha256(a.ravel.read_bytes()).hexdigest()}), file=sys.stderr)
    output = csv.writer(sys.stdout, lineterminator="\n")
    output.writerow(("fixture", "sample", "pair", "order", "layout", "wall_ns", "cpu_ns", "record_count",
                     "record_wire_bytes", "allocated_layout_bytes", "layout_file_bytes",
                     "verified_wire_read_bytes", "exact_read_sha256"))
    orders = tuple(permutations(variants))
    for name, request in (("random-full", shuffled), ("hot-repeat", hot), ("fresh-point", point)):
        expected = read_loose(rows, request)
        for pair in range(a.rounds):
            for position, name_variant in enumerate(orders[pair % len(orders)], 1):
                result, wall, cpu = timed(lambda: variants[name_variant](request))
                assert result == expected
                file_bytes, disk_bytes, _, _ = layout[name_variant]
                output.writerow((a.label, name, pair + 1, position, name_variant, wall, cpu, len(rows),
                                 logical, disk_bytes, file_bytes, *result))
                sys.stdout.flush()
