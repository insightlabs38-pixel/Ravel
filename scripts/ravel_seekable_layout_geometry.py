#!/usr/bin/env python3
"""Offline research only: byte costs of independently framed exact raw Project archives."""
from hashlib import sha256
import json, mmap
from pathlib import Path
import struct
import sys
import tomllib
import uuid
import zstandard as zstd

def measure(path, expected):
    """Compare actual Zstd stream bytes and decoded working sets; no format emitted."""
    with Path(path).open('rb') as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        marker = b'RAVEL-PROJECT-BUNDLE\x02'
        assert data.read(len(marker)) == marker
        size = struct.unpack('<I', data.read(4))[0]
        assert 0 < size <= 16 << 20
        header = json.loads(data.read(size))
        end_header = data.tell()
        snapshot_id = header['refs']['heads'][header['refs']['primary']]
        snapshot, = (s for s in header['snapshots'] if s['id'] == snapshot_id)
        topology = tomllib.loads(header['manifests'][snapshot['manifest']])
        mounts = {c['mount']: c['id'] for c in topology['components']}
        pins = {p['component']: p for p in snapshot['pins']}
        owners = {p['repository'] for s in header['snapshots'] for p in s['pins']}
        indexed, catalog = {}, bytearray()
        for owner in sorted(owners):
            raw_owner, count = struct.unpack('<16sI', data.read(20))
            assert str(uuid.UUID(bytes=raw_owner)) == owner
            catalog.extend(raw_owner + struct.pack('<I', count))
            rows = indexed[owner] = {}
            for _ in range(count):
                key, kind, length = struct.unpack('<32sBQ', data.read(41))
                at = data.tell()
                rows[key] = (at, length, kind)
                catalog.extend(struct.pack('<32sQQB', key, at, length, kind))
                data.seek(length, 1)
        assert data.tell() + 32 == len(data)
        selected = {}
        def exact(owner, raw_id, kind):
            at, size, actual = indexed[owner][raw_id]
            assert actual == kind
            selected[(owner,raw_id)] = (at,size)
            return data[at:at+size]
        for fullpath, want in expected.items():
            mount, *parts = fullpath.split('/')
            root = pins[mounts[mount]]
            owner = root['repository']
            tree = bytes.fromhex(root['tree'])
            commit = exact(owner, bytes.fromhex(root['commit']), 3)
            assert commit[:32] == tree
            for i, name in enumerate(parts):
                payload = exact(owner, tree, 2)
                entries = struct.unpack_from('<I', payload)[0]
                off, found = 4, None
                for _ in range(entries):
                    n = struct.unpack_from('<Q', payload, off)[0]
                    off += 8
                    end = off+n
                    if payload[off:end] == name.encode():
                        found = payload[end], payload[end+1:end+33]
                    off = end+33
                assert off == len(payload) and found is not None
                mode, child = found
                if i+1 < len(parts):
                    assert mode == 3
                    tree = child
                else:
                    assert mode in (1,2) and exact(owner,child,1)==want
        params = zstd.ZstdCompressionParameters.from_level(
            3, window_log=23, write_checksum=1, write_content_size=0
        )
        compressor = zstd.ZstdCompressor(compression_params=params)
        # Zstd stores neither the Project catalog nor a per-object index.
        # The IR below charges it in full for every experimental fetch.
        index_bytes = len(compressor.compress(catalog))
        measures = []
        for chunk in [128<<10, 512<<10, 2<<20, 8<<20, len(data)]:
            frames = [compressor.compress(data[i:i+chunk]) for i in range(0,len(data),chunk)]
            required = set(range((end_header-1)//chunk + 1))
            for at, length in selected.values():
                if length:
                    required.update(range(at//chunk,(at+length-1)//chunk+1))
            decoded = sum(min(chunk,len(data)-i*chunk) for i in required)
            frame_table = len(frames)*8 + 17
            # Decode every requested frame again and prove its original byte range.
            decoder=zstd.ZstdDecompressor()
            for i in sorted(required):
                assert decoder.decompress(frames[i], max_output_size=chunk) == data[i*chunk:(i+1)*chunk]
            measures.append(dict(frame_bytes=chunk, frames=len(frames), needed_frames=len(required),
                                 decoded_working_set=decoded,
                                 raw_encoded_bytes=sum(map(len,frames)),
                                 layout_with_index=sum(map(len,frames))+frame_table+index_bytes,
                                 requested_wire_bytes=sum(len(frames[i]) for i in required)+index_bytes+frame_table))
        return dict(project=header['project'], snapshot=snapshot_id, uncompressed=len(data),
                    stored_records=sum(map(len,indexed.values())), exact_selected_records=len(selected),
                    exact_distinct_body_bytes=sum(b for a,b in selected.values()),
                    measured_catalog_bytes=index_bytes, raw_catalog_bytes=len(catalog),
                    path_hashes={p:sha256(v).hexdigest() for p,v in expected.items()}, trials=measures)
