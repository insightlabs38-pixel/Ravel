# Held exchange metadata alternatives

## Retain checked Git metadata buffers

The variant kept a bounded set of already verified Git metadata buffers
until dependency resolution. Final canonical byte checks were still made;
Blobs and over-budget objects used the ordinary path. Across real ripgrep
in both Git object formats and a 16 MiB opaque control, all 72 paired
receipts, native deep proofs, and independent Git roundtrips were exact.

Tmpfs favored the variant, but the primary ext4 SHA-1 history was slower
in all six pairs (**2.34→3.09 s** median, CPU **0.46→0.60 s**). SHA-256
timing was mixed. Do not enable this buffer-retention design.

[Patch](GIT_IMPORT_METADATA_V1.patch), [ext4](GIT_IMPORT_METADATA_V1_EXT4.csv),
[tmpfs](GIT_IMPORT_METADATA_V1_TMPFS.csv). Apply against source
`0b4cc1940b7b6b305b20f2eef0be5512ecf6311fec8e9d9d624f568057e777e5`
and run `scripts/git-import-verified-metadata-holdout.py` on isolated scratch.

## One-pass validation for full Project S3 restores

The prototype authenticated the canonical descriptor, built its inventory,
and prepared the verified Project header once before creating a resume
stage. In 64 exact RustFS comparisons, selected component recovery on 384
published Snapshots improved from **44.81 to 37.37 ms** median in every
pair. The same full Project restore had mixed elapsed time and worse
median process CPU. Keep the existing full receiver rather than adopting
this larger change on selected-component evidence.

[Patch](S3_PROJECT_ONE_PASS_FULL.patch) and [raw pairs](S3_PROJECT_ONE_PASS_FULL.csv).
Apply the prototype to the same source above and run
`scripts/s3-project-validate-once-holdout.py` against an isolated provider.
