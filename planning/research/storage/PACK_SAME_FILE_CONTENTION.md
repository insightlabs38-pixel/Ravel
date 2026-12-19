# Contended reads within one live Blob pack

A live pack retains its buffered serial reader for uncontended calls.
On Unix a contended read can use a single nonblocking spare with a
positional cursor on the same open file and exact immutable index.
Raw reads remain bounded streams; compressed reads use the spare only
up to 256 KiB decoded. Large compressed reads and a busy spare use the
original reader. The spare adds at most one descriptor per cached pack,
shares its index, and never opens a replacement path. Frame, native
identity, and full-body checks are unchanged. Non-Unix keeps the
original serialization.

A deterministic test holds one output in its writer and verifies a
different Blob in that same pack before releasing the writer, for both
raw and compact formats. It uses the ordinary native pool, not an
unlocked artificial API. The normal packed restore, concurrent pack
publication, and corrupt-local-object refusal tests also passed.

Eight rotated optimized pairs used actual Ravel source files from the
pinned source plus a 33 MiB raw control, a separate source-only pack,
and exact verified output. The same executable compares the
serialized read path and the bounded spare on ext4:

| Warm workload | Median small-read p99 | Median whole fixture time |
| --- | ---: | ---: |
| Same pack with concurrent large reads | 164 → 107 µs (8/8) | 115 → 90 ms (8/8) |
| Disjoint pack control | 117 → 119 µs (3/8) | 87.1 → 86.6 ms (5/8) |
| Serial control | 112 → 111 µs (4/8) | 21.7 → 22.3 ms (3/8) |

The improvement is scoped to real wait behind a different active
record. This compares reader paths in one optimized binary, not
process-wide request latency or independent release builds.
[Raw pairs](PACK_SAME_FILE_CONTENTION_EXT4.csv) and
[build pins](PACK_SAME_FILE_CONTENTION_EXT4.meta).
Reproduce with
`TMPDIR=DISPOSABLE_EXT4 cargo test --release --locked --all-features --lib positional_pack_contention_holdout -- --ignored --nocapture`.
