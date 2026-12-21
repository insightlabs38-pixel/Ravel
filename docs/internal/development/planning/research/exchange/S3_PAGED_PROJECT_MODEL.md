# Project bank control pages

An ordinary S3 Project bank uses one canonical object catalog, with up to
131,072 rows. The optional paged representation keeps bounded, immutable
first-byte ID ranges below a separate checked root. The exact Project ref
still uses one conditional write after object and catalog readback. The
root commits the ordered ranges, counts, lengths and exact page identities.
Old clients cannot interpret the new root. The native repository objects,
remote Blob bodies and chunk identities do not change.

## Comparison

[Git's MIDX](https://git-scm.com/docs/multi-pack-index) uses sorted IDs
and prefix fan-out to find immutable packed objects.
[Iceberg's manifest lists](https://iceberg.apache.org/spec/#manifest-lists)
separate a checked manifest directory from the selected records.
Ravel uses bounded pages for point acquisition, not a provider's object
listing or any claim about mutable file or table authority.
[S3 conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html)
remain provider-qualified, not assumed from a successful simple GET.

The [local QEMU object-ID model](S3_PAGED_QEMU_DISTRIBUTION_MODEL.json)
compares exact reachable Git IDs, not runtime or Ravel's native IDs.
From v2.9.0 to v2.10.0 it added 18,439 IDs to 308,892 and removed none.
One added ID changed one of 256 prefix pages but changed 75 of 151
rank-partitioned pages. The full v2.10 update changed every page in both
variants. An append-only overlay would carry the added rows in ten
2,048-row pages, but would add lookups and need explicit lifetime and
replacement rules. This is evidence against treating stable partitions
as efficient major-release deltas; an overlay is not enabled.
Reproduce with `python3 scripts/project-bank-pagination-study.py QEMU v2.9.0 v2.10.0`.

A selected component path checks its exact Snapshot and opens only catalog
pages reached by that path's Commit, Trees and Blobs. It need not open or
validate unrelated pages or bodies. Whole-bank operations still verify
the complete catalog and closure. Physical timing, encoded catalog size
and sparse transfer are separate concerns.

## Why catalog pages do not contain all neighboring bodies

A [second exact QEMU inventory](S3_QEMU_METADATA_REQUEST_MODEL.json)
contains 195,823 Commit/Tree bodies, including 131,638 bodies of at most
4 KiB. Co-packing could reduce full-restore requests, but a whole-prefix
body strategy would make four [actual QEMU path queries](S3_QEMU_SPARSE_METADATA_MODEL.json)
read 5.39–11.25 MB for 5.22–9.13 KB of metadata. This is an uncompressed
Git wire model, not measured provider traffic. That is why the shipped
candidate separates catalog pages from object bodies.
A future packed transport needs independently checked selected ranges and
must compare full replay with cold path overfetch before admission.
[Restic's pack index design](https://restic.readthedocs.io/en/v0.18.1/design.html)
and [Xet's indexed container](https://github.com/huggingface/hub-docs/blob/main/docs/xet/xorb.md)
provide contrasting independent designs; neither is Ravel's wire format.
