# Empirical evaluation

Ravel records real workload and control outcomes, not a single headline
throughput number. A qualification names an exact source or executable,
input history, feature/profile, and what was independently checked.
Allocated storage, decoded bytes, transfer bytes, and RSS are different
measurements. Compare like-for-like before attributing a speedup or a
density improvement.

| Workload | Observed result | What was checked |
| --- | --- | --- |
| Large QOI-derived Git history | 1,002,915 objects; about 202 MB packed versus 4.25 GB allocated loose | Independent exact native and Git identities after offline migration. This is one repetitive history, not a general compression ratio. |
| Real QEMU and QOI Project on RustFS | 328,390 native objects and 6.73 GB decoded | Exact independent pins and 13 QEMU Gitlinks after disabling the original owners. |
| 3,160-file real Rustdoc artifact | Median cold upload 30.3 → 5.8 s on loopback RustFS | Same object IDs and 50,094,560 transferred content bytes in matched runs. |
| Select one offsite file | 15.58 MB rather than 74.30 MB encoded archive transfer | The same 12-byte output, using two checked parts. This is a selected-file result, not whole-backup verification. |

[Compact Git evidence](../internal/development/planning/research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json) ·
[QEMU/QOI restore](../internal/development/planning/research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json) ·
[Rustdoc measurements](../internal/development/planning/research/exchange/S3_WIDE_RUSTDOC_ARTIFACT.md) ·
[Selected S3 receipt](../internal/development/planning/research/exchange/S3_PIN_BACKUP_PROJECTION_RAVEL.json).

Negative results also matter. Retained depth-one deltas reduced stored
source history but increased verified read cost and lost on mixed pin
lifetimes; they were not enabled by default.
[Retained-delta evidence](../internal/development/planning/research/storage/RETAINED_DELTAS.md).
A fixed seekable archive geometry lowered narrow decoded work but
significantly expanded full real histories; the normal format was kept.
[Seekable geometry control](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_SEEKABLE_GEOMETRY.md).

The [evidence archive](../internal/development/planning/research/) includes
reproducers and controls where they exist. Re-run the harness on the exact
source, provider, and workload you intend to compare. Loopback transfer
is not a WAN estimate; dedicated stress inputs are not ordinary user
latency.
