# Held: two pending verified Project S3 parts

The experiment overlaps at most two 8 MiB Project part admissions while
keeping exact request checks, readback, ordered descriptors and Project
ref CAS. Duplicate IDs in one batch are not raced against themselves.
The current default keeps the serial part loop. Do not infer a general
throughput improvement from the intermediate timing alone.

One 72 MiB + 17 byte fixture used distinct slices of the exact dd9cfe6
compressed Ravel build; a separate repeated-part fixture checks physical
put accounting, ordered witnesses, complete restoration and refusal of
an incompatible final prior part. Native qualification passed 27 tests
with six dedicated ignores, strict lint, default build, formatting and
the 1 MiB CLI stack. Exact actual loopback tests used pinned RustFS and
fresh disposable servers, with network fixtures bound to loopback only.

| Measurement | Serial | Two pending | Paired wins for two |
| --- | ---: | ---: | ---: |
| In-memory stage, no added latency, fresh | 91.00 ms | 94.23 ms | 1/4 |
| In-memory stage, 10 ms injected per request, fresh | 429.81 ms | 294.01 ms | 3/4 |
| In-memory stage, 40 ms injected per request, fresh | 1572.28 ms | 819.37 ms | 4/4 |
| Actual RustFS segment stage, fresh | 522.49 ms | 373.16 ms | 6/6 |
| Actual RustFS segment stage, witnessed | 59.17 ms | 60.66 ms | 3/6 |
| Actual RustFS complete Project push, fresh | 575.12 ms | 588.47 ms | 3/6 |
| Actual RustFS complete Project reconcile | 77.09 ms | 84.16 ms | 2/6 |

The separate timed memory fixture sampled median client peak during
the fresh segment stage at 47,854 versus 60,314 KiB (+12,460 KiB).
The complete CLI had mixed fresh timings, slightly more CPU in the
median, and similar process peak RSS (42,190 versus 41,980 KiB). Its
two independent components were cloned, deep-verified and materialized
in **every** matched arm. Snapshot identities, exact restored bytes,
reused/copy/read counts, and warm witness counts matched. The full CLI
results and extra isolated peak do not justify enabling overlap.
Retest only with a measured high-latency end-to-end workload or after
reducing the readback memory cost.

Reproduce from 14d8a5cc21931bb5a0cf47ebaea0318644a7fd95eefacf88a42be38a5217b99f:
apply [the experiment patch](S3_SEGMENT_OVERLAP_EXPERIMENT.patch) to an
independent checkout. Set RAVEL_PROJECT_UPLOAD_ASSET to the archive whose
SHA-256 is 1a542f588a74c92becfcf7ea366acecd52084b6fe5659a85508585f0b32e78ee,
and RAVEL_S3_SEGMENT_BENCH_SCRATCH to disposable scratch. Run
cargo test --release --all-features --lib project_segment_confirmation_width_holdout -- --include-ignored --nocapture.
The [real lab patch](S3_SEGMENT_OVERLAP_REAL_LAB.patch) adds an explicit
loopback-only RAVEL_SEGMENT_REAL_LOOPBACK mode for a local fixture bucket
named ravel-fixture and RAVEL_SEGMENT_REAL_PAIR (1–6). The separate
[RSS lab patch](S3_SEGMENT_OVERLAP_RSS_LAB.patch) adds Linux sampling
with RAVEL_SEGMENT_REAL_RSS=1 and a single RAVEL_SEGMENT_REAL_WIDTH.
Use scripts/s3-segment-overlap-cli-holdout.py SERIAL TRIAL ARCHIVE PAIR
with the same loopback fixture environment for the independent full CLI
paths. Use a fresh disposable instance per pair, never an owner bucket.

Raw rows: [latency model](S3_SEGMENT_OVERLAP_MODEL.csv),
[real stage](S3_SEGMENT_OVERLAP_RUSTFS.csv),
[separate RSS](S3_SEGMENT_OVERLAP_RSS.csv), [full CLI](S3_SEGMENT_OVERLAP_CLI.csv).
