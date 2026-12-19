# Held: reuse the exact metadata bytes for logical hashing

The normal selected S3 path parses the immutable record, regenerates
the canonical bytes to check exact format, and regenerates them again to
compute its typed identity. The experimental path instead hashes the
already-proven canonical bytes with the same typed hash. The first
canonical comparison, expected identity, and selected output checks remain
unchanged. This is not a format or signature change.

| Real native Project | Selected object bytes | Median wall, ms | Median process CPU, ms | Median peak RSS, KiB |
| --- | ---: | ---: | ---: | ---: |
| 8,192 paths | 418,040 | 28.69→26.68 (5/6) | 15.97→16.36 (2/6) | 17,266→17,534 (1/6) |
| 32,768 paths | 1,671,417 | 130.68→73.44 (3/6) | 53.64→55.42 (3/6) | 27,814→28,034 (1/6) |

The numbers in parentheses count favorable paired trials. All four
native Project fixtures, including both independent 64-path controls,
returned identical logical receipts and selected file bytes. The large wall
median is sensitive to outliers and is not corroborated by CPU or RSS.
**Keep the existing path.** Reassess with a demonstrably metadata-bound
lookup or a separately verified less allocation-heavy Tree reader.

[Patch](S3_NATIVE_METADATA_HASH.patch) (checked against the current source;
not applied), [8,192-path rows](S3_NATIVE_METADATA_HASH_8192.csv),
[32,768-path rows](S3_NATIVE_METADATA_HASH_32768.csv) and
[binary/provider hash record](S3_NATIVE_METADATA_HASH.meta).
Rebuild both all-feature release CLIs and use
`scripts/s3-wide-descriptor-holdout.py` on a disposable local RustFS.
The default is 32,768; pass `--wide 8192` for the below-threshold control.
The generic CSV labels compare the stock tiled implementation against the
metadata-only candidate; both use the same JSON decoder.
