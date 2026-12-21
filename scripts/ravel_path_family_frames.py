#!/usr/bin/env python3
"""Research-only, measured Project archive frame layouts; no new format emitted."""
from collections import defaultdict
from dataclasses import dataclass
from hashlib import sha256
import json
import mmap
from pathlib import Path
import struct
import tomllib
import uuid

import zstandard as zstd


@dataclass(frozen=True)
class Record:
    start: int
    body: int
    size: int
    kind: int


def parse(data):
    marker = b"RAVEL-PROJECT-BUNDLE\x02"
    assert data.read(len(marker)) == marker
    size, = struct.unpack("<I", data.read(4))
    assert 0 < size <= 16 << 20
    header = json.loads(data.read(size))
    fixed = bytearray(data[:data.tell()])
    owners = {row["repository"] for snap in header["snapshots"] for row in snap["pins"]}
    records = {}
    owner_names = {}
    for name in sorted(owners):
        raw = data.read(20)
        owner, count = struct.unpack("<16sI", raw)
        assert str(uuid.UUID(bytes=owner)) == name
        owner_names[name] = owner
        fixed.extend(raw)
        for _ in range(count):
            start = data.tell()
            obj, kind, length = struct.unpack("<32sBQ", data.read(41))
            body = data.tell()
            assert length <= len(data) - body
            assert (owner, obj) not in records
            records[owner, obj] = Record(start, body, length, kind)
            data.seek(length, 1)
    assert data.tell() + 32 == len(data)
    fixed.extend(data.read(32))
    return header, bytes(fixed), records, owner_names


def tree_nodes(data, record):
    assert record.kind == 2
    count, = struct.unpack_from("<I", data, record.body)
    cursor = record.body + 4
    for _ in range(count):
        length, = struct.unpack_from("<Q", data, cursor)
        cursor += 8
        name = data[cursor:cursor+length]
        cursor += length
        yield name, data[cursor], data[cursor+1:cursor+33]
        cursor += 33
    assert cursor == record.body + record.size


def query_records(data, header, records, owner_names, expected):
    snapshot_id = header["refs"]["heads"][header["refs"]["primary"]]
    snapshot, = (snap for snap in header["snapshots"] if snap["id"] == snapshot_id)
    topology = tomllib.loads(header["manifests"][snapshot["manifest"]])
    mounts = {component["mount"]: component["id"] for component in topology["components"]}
    pins = {pin["component"]: pin for pin in snapshot["pins"]}
    queries = {}
    for path, want in expected.items():
        mount, *parts = path.split("/")
        pin = pins[mounts[mount]]
        owner = owner_names[pin["repository"]]
        commit = owner, bytes.fromhex(pin["commit"])
        root = owner, bytes.fromhex(pin["tree"])
        first = records[commit]
        assert first.kind == 3 and data[first.body:first.body+32] == root[1]
        needed = {commit}
        for i, part in enumerate(parts):
            needed.add(root)
            node, = (row for row in tree_nodes(data, records[root]) if row[0] == part.encode())
            _, mode, child = node
            target = (owner, child)
            if i+1 == len(parts):
                needed.add(target)
                blob = records[target]
                assert mode in (1, 2) and blob.kind == 1
                assert data[blob.body:blob.body+blob.size] == want
            else:
                assert mode == 3
                root = target
        queries[path] = frozenset(needed)
    queries["all-selected"] = frozenset().union(*queries.values())
    return snapshot_id, queries


def path_families(data, records):
    paths = {}
    seen = set()
    roots = []
    for (owner, _), record in records.items():
        if record.kind == 3:
            roots.append((owner, data[record.body:record.body+32], b""))
    while roots:
        owner, tree, parent = roots.pop()
        if (owner, tree, parent) in seen:
            continue
        seen.add((owner, tree, parent))
        obj = owner, tree
        if obj not in paths or parent < paths[obj]:
            paths[obj] = parent
        for name, mode, key in tree_nodes(data, records[obj]):
            path = parent + b"/" + name
            if mode == 3:
                roots.append((owner, key, path))
            elif mode in (1, 2, 4):
                entry = owner, key
                if entry not in paths or path < paths[entry]:
                    paths[entry] = path
    return paths, len(seen)


def run_layout(data, fixed, records, queries, names, compressor, kind, budget):
    if kind == "wire-order":
        order = list(records)
    elif kind == "type-separated":
        order = sorted(records, key=lambda key: (key[0], records[key].kind, key[1]))
    else:
        order = sorted(records, key=lambda key: (key[0], records[key].kind, names.get(key, b""), key[1]))
    selected = frozenset().union(*queries.values())
    spans, lengths, bodies = {}, [], {}
    buffer = bytearray()
    need_frame = False

    def flush():
        nonlocal need_frame
        if not buffer:
            return
        body = compressor.compress(buffer)
        if need_frame:
            bodies[len(lengths)] = (body, len(buffer))
        lengths.append((len(body), len(buffer)))
        buffer.clear()
        need_frame = False

    for key in order:
        row = records[key]
        length = row.body + row.size - row.start
        if buffer and len(buffer) + length > budget:
            flush()
        spans[key] = len(lengths), len(buffer)
        need_frame |= key in selected
        buffer.extend(data[row.start:row.start+length])
        if len(buffer) >= budget:
            flush()
    flush()
    expected_raw = len(fixed) + sum(length for _, length in lengths)
    assert expected_raw == len(data)
    # Each sorted page has an owner+object key, frame number, in-frame
    # offset and object size. The charged page directory has a binary
    # key fence plus stored extent for every catalog page.
    catalog = bytearray()
    page, index_sizes, page_for_key = 0, [], {}
    for position, key in enumerate(sorted(records)):
        frame, offset = spans[key]
        row = records[key]
        catalog.extend(struct.pack("<16s32sIQQB", *key, frame, offset, row.size, row.kind))
        page_for_key[key] = page
        if (position + 1) % 256 == 0:
            index_sizes.append(len(compressor.compress(catalog)))
            catalog.clear()
            page += 1
    if catalog:
        index_sizes.append(len(compressor.compress(catalog)))
    fixed_cost = len(compressor.compress(fixed)) + 16 + 12 * len(lengths) + 64 * len(index_sizes)
    stored = fixed_cost + sum(c for c, _ in lengths) + sum(index_sizes)
    decoder = zstd.ZstdDecompressor()
    decoded = {i: decoder.decompress(body, max_output_size=n) for i, (body, n) in bodies.items()}
    assert all(len(decoded[i]) == n for i, (_, n) in bodies.items())
    for key in selected:
        frame, offset = spans[key]
        row = records[key]
        n = row.body + row.size - row.start
        assert decoded[frame][offset:offset+n] == data[row.start:row.start+n]
    measured_queries = {}
    for name, subset in queries.items():
        frames = {spans[key][0] for key in subset}
        indexes = {page_for_key[key] for key in subset}
        measured_queries[name] = {
            "frames": len(frames), "catalog_pages": len(indexes),
            "wire_bytes": fixed_cost + sum(lengths[i][0] for i in frames)
                          + sum(index_sizes[i] for i in indexes),
            "decoded_frame_bytes": len(fixed) + sum(lengths[i][1] for i in frames),
        }
    return {"layout": kind, "target_frame_bytes": budget, "frames": len(lengths),
            "full_stored_bytes": stored, "catalog_pages": len(index_sizes),
            "encoded_catalog_bytes": sum(index_sizes), "queries": measured_queries}


def measure(path, expected):
    with Path(path).open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as raw:
        header, fixed, records, owners = parse(raw)
        snapshot, queries = query_records(raw, header, records, owners, expected)
        paths, tree_visits = path_families(raw, records)
        compressor = zstd.ZstdCompressor(compression_params=zstd.ZstdCompressionParameters.from_level(
            3, window_log=23, write_checksum=1, write_content_size=0))
        flat = len(compressor.compress(raw))
        trials = [run_layout(raw, fixed, records, queries, paths, compressor, choice, size)
                  for size in [1 << 20, 4 << 20, 8 << 20]
                  for choice in ["wire-order", "type-separated", "path-family"]]
    return {"snapshot": snapshot, "typed_records": len(records), "tree_path_visits": tree_visits,
            "labeled_path_records": len(paths), "matched_single_frame_baseline_bytes": flat,
            "requested_exact_sha256": {name: sha256(body).hexdigest() for name, body in expected.items()},
            "promotion_threshold": "at most 1.10x matched baseline storage and at most 0.45x full wire for all selected paths",
            "trials": trials}
