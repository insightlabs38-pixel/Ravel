# Held: indexed independently framed Project backups

Ravel SHA-256 and QOI SHA-1 real histories; 12,616 owner-scoped records.
The same four Git files match exact bytes in raw, current compact and
every requested experimental frame. The selection traverses 10 native
records and checks 188,925 distinct body bytes. This measures wire/layout
geometry, not wall time, peak RSS, or a production verifier.

| Geometry | Stored archive + index | Selected wire prototype | Decoded working set |
|---|---:|---:|---:|
| Current Ravel single frame, two-pass reader | 15.89 MB | not measured | 259.88 MB |
| Independent frames: 128 KiB | 45.04 MB | 0.97 MB | 1.57 MB |
| Independent frames: 512 KiB | 39.37 MB | 1.81 MB | 5.24 MB |
| Independent frames: 2 MiB | 30.52 MB | 3.92 MB | 17.99 MB |
| Independent frames: 8 MiB | 20.41 MB | 7.80 MB | 53.64 MB |
| One frame with the experimental catalog | 16.15 MB | 16.15 MB | 145.92 MB |

The model charges the entire compressed typed offset catalog (486 KB)
and the standard frame table. Its Zstd level, 8 MiB window and frame
checksum match the native encoder; it does not promise identical bits.
Eight MiB frames reduced decode 79% but enlarged backups 28%; the fast
128 KiB variant nearly tripled disk. Keep current raw and compact
readers unchanged. Revisit only with a bounded paged catalog and
content-aware clustering, and test separate text/binary/high-entropy
holdouts before considering any additional archive format.

Primary designs: [Zstd seekable framing](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md)
and [Git pack/index format](https://git-scm.com/docs/gitformat-pack).
The index is transport metadata, not authority over file IDs.

Reproduce: Python 3.11+ with zstandard installed, pass a Ravel binary,
local Ravel and QOI Git sources, Ravel pin
`1f3a32300b07119c59c81e682b13c66c4eeaef1448a0b2912f57324e43f22803`,
QOI pin `ffb2d2cb74a1de60819b21b939f7209aa53e91c1`, then `--mounted`
and `--seekable-research` to
`scripts/project-archive-path-history-holdout.py`. The script creates and removes
only disposable imported repositories. No index format is emitted.
