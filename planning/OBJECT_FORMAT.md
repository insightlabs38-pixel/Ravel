# Raw Blob v1 checkpoint

Logical digest: BLAKE3-256 over ASCII RAVEL-OBJECT, NUL, version u16 LE = 1, kind u8 = 1, payload length u64 LE, exact blob bytes. Canonical input for abc in hex: 524156454c2d4f424a454354000100010300000000000000616263. Display/object paths use precisely 64 lowercase hexadecimal digits.

The 24-byte loose header is RVOB, physical version u16 LE = 1, kind u8 = 1, codec u8 = 0, decoded length u64 LE, stored length u64 LE. Raw lengths agree; file length must match exactly. This lane uses 64 KiB streaming buffers and a 1 TiB declared-size ceiling; object bytes must match the requested digest before being accepted. Storage is objects/first-two-hex/remaining-hex in a trusted local pool. Other formats/codecs are refused in this checkpoint, not silently reinterpreted.

A same-filesystem staging file is written, flushed, reread and verified before no-clobber publication. An existing destination is verified, not overwritten. Unix directory syncs are issued on this path; no physical power-loss guarantee or equivalent Windows directory flush is claimed. An interrupted writer can leave an unreferenced staging file; automatic cleanup and collector authority are intentionally not implemented. Tree, commit, tag, Zstd, and portable checkout qualification are not part of this checkpoint.
