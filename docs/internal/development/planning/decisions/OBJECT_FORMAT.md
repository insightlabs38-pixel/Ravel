# Immutable object format v1

Logical digest: BLAKE3-256 over ASCII RAVEL-OBJECT, NUL, version u16 LE = 1, kind u8 = 1, payload length u64 LE, exact blob bytes. Canonical input for abc in hex: 524156454c2d4f424a454354000100010300000000000000616263. Display/object paths use precisely 64 lowercase hexadecimal digits.

The 24-byte loose header is RVOB, physical version u16 LE = 1, kind u8 = 1, codec u8 = 0, decoded length u64 LE, stored length u64 LE. Raw lengths agree; file length must match exactly. This lane uses 64 KiB streaming buffers and a 1 TiB declared-size ceiling; object bytes must match the requested digest before being accepted. Storage is objects/first-two-hex/remaining-hex in a trusted local pool. Other formats/codecs are refused in this checkpoint, not silently reinterpreted.

A same-filesystem staging file is written, flushed, reread and verified before no-clobber publication. An existing destination is verified, not overwritten. Unix directory syncs are issued on this path; no physical power-loss guarantee or equivalent Windows directory flush is claimed. An interrupted writer can leave an unreferenced staging file; automatic cleanup and collector authority are intentionally not implemented. Blobs use the streaming raw lane. Tree, Commit, and Tag use raw or a single Zstd level-3 frame, selecting Zstd only when it reduces stored bytes. Metadata is fully checked before acceptance, with a bounded decode and exact digest and syntax validation. Portable checkout is out of scope here.


## Canonical metadata payloads

All fixed-width integers are little endian. Byte strings are u64 length followed by exact bytes; object IDs within payloads are 32 raw bytes. Type values are 1 Blob, 2 Tree, 3 Commit, 4 annotated Tag. Subsequent v2.2 reserved type values are currently refused. Payloads are bounded to 64 MiB; decoders reject truncation and trailing bytes.

- Tree: u32 count, then raw name, one-byte mode, and child ID per entry. Modes 1 file, 2 executable, 3 directory, 4 symlink. Entries must already be strictly ordered by unsigned name bytes, with no duplicates. Names preserve non-UTF-8 bytes; checkout will independently check local path support.
- Commit: root ID, u32 parent count, ordered distinct parent IDs, author, committer, message. An identity is name bytes, email bytes, signed i64 seconds, and signed i16 timezone offset in minutes.
- Tag: one-byte target kind, target ID, tag name, tagger identity, and message. Detached signatures are not hashed as part of these objects.

The tests compare independent header bytes, exact tree bytes and domain separation, and exercise truncated, unsorted, duplicate, unknown-mode, and trailing cases. No type-mismatched tree traversal or on-disk metadata read is claimed until pool/repository integration.
