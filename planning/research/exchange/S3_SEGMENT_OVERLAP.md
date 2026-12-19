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

The separate timed memory fixture sampled median client peak during
the fresh segment stage at 47,854 versus 60,314 KiB (+12,460 KiB).

**Correction to the first full-CLI run:** both copied CLI executables had
SHA-256 4aadd2eb60a396ecb59024ddc7b73e845f1c00b21ac6b4220abf11555ed5eaac.
Cargo reused a build across distinct checkouts. The recorded complete
upload/reconcile timings are an A/A noise control, not a width-one versus
width-two comparison. Those executions still verified exact independent
clones, but prove no default performance conclusion. The earlier
segment and RSS measurements switched the width inside one executable
and are unaffected. Product behavior remains serial pending an exact
fresh-build full-CLI comparison. The driver now rejects identical executables. The corrected comparison
below uses clean package-level release builds between variants.

**Corrected full-CLI comparison.** Six new alternating real RustFS pairs
used separately cleaned release package builds with distinct binary
digests: serial ea81c34afbbbb23fded775606218002dcea5f88f3ce6ce816766486e23f3838a;
two parts 1e2c89f2228f328a0ca8fb1184505a540f0f9191aabb9a9478ca301318a97439.
The clean-build guard ran before the first actual provider fixture.

| Complete matched Project workflow, buffered readback | Serial | Two pending | Paired wins for two |
| --- | ---: | ---: | ---: |
| Actual RustFS fresh push | 678.85 ms | 443.10 ms | 4/6 |
| Actual RustFS witnessed reconcile | 72.42 ms | 76.63 ms | 2/6 |

Fresh client median peak RSS was 42,208 versus 59,068 KiB; witnessed
was 33,040 versus 41,010 KiB. Fresh client CPU was 197.00 versus 225.20
ms, and both arms restored and deep-verified the exact two-repository
Project every time. Transfer/head witness counts stayed equal. This is
evidence of a fresh upload speed/memory tradeoff **on the older buffered
readback path**, not a verdict about combining with the newly admitted
streaming readback. Keep the current serial default. A possible follow-up
is one versus two only for fresh uploads on the same streamed baseline,
keeping warm reconciles single-part. [Corrected CSV](S3_SEGMENT_OVERLAP_DISTINCT_CLI.csv).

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
[separate RSS](S3_SEGMENT_OVERLAP_RSS.csv), [invalid full-CLI comparison, retained as A/A](S3_SEGMENT_OVERLAP_CLI.csv).
