# Avoid flushing the unused copy of a large loose duplicate

Staging still consumes and hashes the entire input and checks any exact
expected ID. If an ordinary loose copy already exists, it verifies that
copy's exact bytes, drops the unused temporary copy without a data flush
or verification read, and completes both existing directory durability
barriers. Missing and packed-only objects keep the original publication
path. Corruption, a wrong expected ID, and short or trailing source bytes
still refuse. The transient copy is still written, so no scratch-space
or persistent-storage savings are claimed.

Six rotated optimized Linux/ext4 pairs used independently restored bases.
One had deterministic large data plus the checked private Ravel archive.
The other used the same archive with real Git, Python, GCC and OpenSSL
executables as inert Blob bytes. All staged IDs and payload checks
matched. Warm repeated unchanged staging took **59.31→30.81 ms** on
16.09 MB (CPU 32.29→23.23 ms; 5/6 favorable each) and **81.24→51.74 ms**
on 22.98 MB (CPU 46.02→42.72 ms; 5/6). Real mixed inputs improved
89.14→57.03 ms in all six wall comparisons; the controlled mixed
case was not a consistent win. Fully changed cases did not establish
a general speed difference.

A separate untimed local libc observer captured 27→20 `fsync` calls on
seven retained large files and 21→16 on five, not a full syscall trace
or a measurement of physical disk writes. The branch for small objects
is unchanged. One initial small result was unfavorable but the separate
18-pair control was mixed (10/18 wall, 9/18 CPU), with no small-object
speed claim. All output checks remained exact in both sizes.

[Controlled and mixed](LARGE_DUPLICATE_STAGE_MIXED.csv),
[independent real files](LARGE_DUPLICATE_STAGE_REAL.csv),
[small-only control](LARGE_DUPLICATE_STAGE_SMALL.csv), and
[binaries/corpus and diagnostic counts](LARGE_DUPLICATE_STAGE.meta).
Reproduce with `python3 scripts/large-duplicate-staging-holdout.py OLD_RAVEL NEW_RAVEL CHECKED_ARCHIVE EXT4_SCRATCH`;
pass `--real-blobs FILE` for each independent real Blob, and
`--libc-sync-count` for the separate optional Linux diagnostic.
