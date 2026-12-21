#!/usr/bin/env python3
"""Research-only on-disk frame experiment. Run on disposable trusted fixtures."""
from bisect import bisect_right
from collections import OrderedDict, defaultdict
from hashlib import sha256
import json
import mmap
from pathlib import Path
import struct

import zstandard as zstd
from ravel_path_family_frames import parse, path_families, query_records

MAGIC = b"RV-FAMILY-FRAME-RESEARCH\x01"
ROW = struct.Struct("<16s32sIQQB")
PAGE = 256
LIMIT = 512 << 20


def parameters():
    return zstd.ZstdCompressor(compression_params=zstd.ZstdCompressionParameters.from_level(
        3, window_log=23, write_checksum=1, write_content_size=0))


def write(path, raw, fixed, records, families, maximum, original_digest):
    """Write fixture frames, paged typed catalog, and an explicit footer."""
    with path.open("xb") as output:
        output.write(MAGIC)
        zip_frame = parameters().compress

        def stored(blob):
            encoded = zip_frame(blob)
            result = (output.tell(), len(encoded), len(blob))
            output.write(encoded)
            return result

        fixed_ref = stored(fixed)
        positions, frames = {}, []
        batch = bytearray()

        def flush():
            if batch:
                frames.append(stored(batch))
                batch.clear()

        for key in sorted(records, key=lambda k: (k[0], records[k].kind, families.get(k, b""), k[1])):
            record = records[key]
            length = record.body + record.size - record.start
            if batch and len(batch) + length > maximum:
                flush()
            positions[key] = (len(frames), len(batch))
            batch.extend(raw[record.start:record.body+record.size])
            if len(batch) >= maximum:
                flush()
        flush()

        pages = []
        entries = sorted(records)
        for i in range(0, len(entries), PAGE):
            selected = entries[i:i+PAGE]
            rows = bytearray()
            for key in selected:
                rows.extend(ROW.pack(*key, *positions[key], records[key].size, records[key].kind))
            floor = (selected[0][0]+selected[0][1]).hex()
            pages.append((floor, stored(rows)))
        directory = json.dumps({"frames":frames, "pages":pages, "fixed":fixed_ref,
                                "raw_length":len(raw), "raw_sha256":original_digest},
                               sort_keys=True, separators=(",",":")).encode()
        start = stored(directory)
        output.write(struct.pack("<QQQ", *start))
    return path.stat().st_size


class Reader:
    def __init__(self, path):
        self.raw = path.open("rb")
        self.size = path.stat().st_size
        assert self.raw.read(len(MAGIC)) == MAGIC
        self.read_bytes = len(MAGIC)+24
        self.decoded = 0
        self.raw.seek(-24, 2)
        index = struct.unpack("<QQQ", self.raw.read(24))
        self.index_end = self.size - 24
        self.directory = json.loads(self.read_extent(index, 16 << 20))
        self.starts = [bytes.fromhex(row[0]) for row in self.directory["pages"]]
        assert self.starts == sorted(set(self.starts))
        self.fixed = self.read_extent(self.directory["fixed"], 16 << 20)
        self.page_cache = {}
        self.frame_cache = OrderedDict()
        self.frames_opened = set()
        self.cached_bytes = 0

    def read_extent(self, extent, budget):
        start, stored, amount = extent
        assert len(MAGIC) <= start <= self.index_end
        assert 0 < stored <= self.index_end-start
        assert 0 < amount <= budget
        self.raw.seek(start)
        content = self.raw.read(stored)
        assert len(content) == stored
        self.read_bytes += stored
        result = zstd.ZstdDecompressor().decompress(content, max_output_size=amount)
        assert len(result) == amount
        self.decoded += amount
        return result

    def page(self, number):
        if number not in self.page_cache:
            floor, extent = self.directory["pages"][number]
            rows = list(ROW.iter_unpack(self.read_extent(extent, ROW.size*PAGE)))
            assert 0 < len(rows) <= PAGE
            full = [owner+key for owner, key, *_ in rows]
            assert full == sorted(set(full)) and full[0].hex() == floor
            if number+1 < len(self.starts):
                assert full[-1] < self.starts[number+1]
            self.page_cache[number] = {(r[0],r[1]):r[2:] for r in rows}
        return self.page_cache[number]

    def record(self, key):
        number = bisect_right(self.starts, key[0]+key[1])-1
        assert number >= 0
        frame, offset, size, kind = self.page(number)[key]
        if frame not in self.frame_cache:
            extent = self.directory["frames"][frame]
            body = self.read_extent(extent, LIMIT)
            self.frames_opened.add(frame)
            while self.frame_cache and self.cached_bytes + len(body) > 16 << 20:
                _, dropped = self.frame_cache.popitem(last=False)
                self.cached_bytes -= len(dropped)
            self.frame_cache[frame] = body
            self.cached_bytes += len(body)
        self.frame_cache.move_to_end(frame)
        buf = self.frame_cache[frame]
        view = memoryview(buf)[offset:offset+41+size]
        assert len(view) == 41+size and bytes(view[:32]) == key[1]
        assert view[32] == kind and struct.unpack_from("<Q", view, 33)[0] == size
        return view

    def rebuild(self, into):
        """Reconstruct the exact canonical wire and check the original digest."""
        marker = b"RAVEL-PROJECT-BUNDLE\x02"
        assert self.fixed.startswith(marker)
        prefix_len = len(marker)+4+struct.unpack_from("<I", self.fixed, len(marker))[0]
        fixed_tail = self.fixed[prefix_len:-32]
        assert len(fixed_tail) % 20 == 0
        owner_counts = [(block[:16], struct.unpack_from("<I", block, 16)[0])
                        for i in range(0, len(fixed_tail), 20)
                        for block in [fixed_tail[i:i+20]]]
        keys = [k for i in range(len(self.starts)) for k in self.page(i)]
        assert len(keys) == sum(count for _, count in owner_counts)
        keys = iter(keys)
        by_frame = defaultdict(list)
        position = prefix_len
        with into.open("x+b") as output:
            output.write(self.fixed[:prefix_len])
            for owner, count in owner_counts:
                output.seek(position)
                output.write(owner + struct.pack("<I", count))
                position += 20
                for _ in range(count):
                    key = next(keys)
                    assert key[0] == owner
                    page = bisect_right(self.starts, key[0]+key[1])-1
                    frame, offset, size, kind = self.page(page)[key]
                    by_frame[frame].append((offset, position, size, kind, key))
                    position += 41+size
            output.seek(position)
            output.write(self.fixed[-32:])
            assert position+32 == self.directory["raw_length"]
            # Visit each frame once, writing to the independently reconstructed
            # raw canonical ordinal positions rather than replaying index seeks.
            for i, extent in enumerate(self.directory["frames"]):
                body = self.read_extent(extent, LIMIT)
                cursor = 0
                for offset, target, size, kind, key in sorted(by_frame.pop(i, [])):
                    assert offset == cursor and offset+41+size <= len(body)
                    assert body[offset:offset+32] == key[1] and body[offset+32] == kind
                    assert struct.unpack_from("<Q", body, offset+33)[0] == size
                    cursor += 41+size
                    output.seek(target)
                    output.write(memoryview(body)[offset:cursor])
                assert cursor == len(body)
            assert not by_frame
            output.seek(0)
            rebuilt = sha256()
            while block := output.read(1 << 20):
                rebuilt.update(block)
        assert rebuilt.hexdigest() == self.directory["raw_sha256"]
        return rebuilt.hexdigest()

    def close(self):
        self.raw.close()


def physical_prototype(raw_path, expected, scratch, maximum=4 << 20):
    """Control compare actual wire bytes, routed reads, and whole exact replay."""
    scratch = Path(scratch)
    compressed = scratch/"family.experiment"
    restored = scratch/"restored.ravel"
    with Path(raw_path).open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as raw:
        header, fixed, records, owners = parse(raw)
        ident, queries = query_records(raw, header, records, owners, expected)
        families, _ = path_families(raw, records)
        original = sha256(raw).hexdigest()
        actual = write(compressed, raw, fixed, records, families, maximum, original)
        reader = Reader(compressed)
        try:
            for key in queries["all-selected"]:
                row = records[key]
                assert reader.record(key) == raw[row.start:row.body+row.size]
            chosen = {"actual_selected_wire_bytes":reader.read_bytes,
                      "actual_selected_decoded_bytes":reader.decoded,
                      "frames_read":len(reader.frames_opened),
                      "catalog_pages_read":len(reader.page_cache)}
            reader.close()
            # Reopen independently; selected-only readers did not check the
            # archive as a whole and may have omitted unrelated damage.
            reader = Reader(compressed)
            rebuilt = reader.rebuild(restored)
        finally:
            reader.close()
    assert rebuilt == original
    return {"snapshot":ident, "physical_frame_bytes":actual, "target_frame_bytes":maximum,
            "native_raw_sha256":original,"whole_native_wire_byte_identical":True,
            "selected_objects_exact":len(queries["all-selected"]), **chosen}
