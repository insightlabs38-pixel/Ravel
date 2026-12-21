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

## Compact prepared Git Commit plans

A narrower follow-up retained only typed, canonical Commit fields and
released each Gitoxide read buffer immediately. It left other metadata
and opaque Blob handling unchanged. Twelve focused migration integration
cases, four private process-cut tests, strict checks, and all 72 real
paired measurements reproduced exact native receipts and independent Git
roundtrips. On ext4, SHA-256 median wall time fell 2.19→1.97 s in four of
six pairs, but SHA-1 median wall was flat. In tmpfs the SHA-256 control
went 125→166 ms (only one of six faster), and the opaque ext4 control
used more CPU. Keep the normal migration pipeline; profile the exact
read/decoder/durability split before another retention design.

[Patch](GIT_IMPORT_METADATA_V2.patch), [ext4](GIT_IMPORT_METADATA_V2_EXT4.csv),
and [tmpfs](GIT_IMPORT_METADATA_V2_TMPFS.csv). Use the same exact source
and script as V1. Measured V2 Linux executable SHA-256:
`4531d134a65151a1bdd4835870b4c3598a5e46e1d1266b47f7750f2e8c358ceb`.
