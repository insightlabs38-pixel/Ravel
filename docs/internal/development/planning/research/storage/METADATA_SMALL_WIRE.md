# One bounded read for small metadata records: held

This candidate fed eligible metadata pack records (wire extent up to
4 KiB) through one bounded positioned read using stack scratch. It
borrowed raw bytes while keeping the existing canonical type, length,
identity and codec checks. Large grouped records kept the streaming
reader. The production decoder was shared to exercise the same loose
records; no published layout or pointer meaning changed.

Exact runtime base `46eb0b98f7d323942a7e84855649d34555fb262f3b6156e9c0619d318c9710e5`.
Optimized baseline SHA-256
`ed3fc792168a010dc943f5fcdaca179a6c38f293deaa2fdfe7be24a0ec5ea7b8`;
candidate `e89e97eaceafcb5f5cf133b60d80f7c4f174edb071119234167ebfec75ddc7c2`.
All 192 recorded commands agreed on exact JSON replies within each
cohort. Rust tests compared regular and compressed native metadata
against the stream reader and passed the wide clone lifecycle. Actual
wide verification fit a 1 MiB main stack.

| Eight alternating ext4 pairs | Quick graph median | Graph wins | Deep median | Fresh CLI point median |
| --- | ---: | ---: | ---: | ---: |
| Grouped Ravel | 38.57 → 36.46 ms | 6/8 | 99.01 → 97.78 ms | 5.92 → 6.27 ms |
| Grouped ripgrep | 12.20 → 11.16 ms | 7/8 | 22.93 → 22.14 ms | 4.50 → 4.39 ms |
| Grouped wide Ravel | 47.59 → 45.20 ms | 7/8 | 108.33 → 103.95 ms | 4.32 → 4.41 ms |
| Ordinary loose Ravel | 44.24 → 44.05 ms | 6/8 | 73.47 → 76.24 ms | 4.22 → 4.99 ms |

The native wide receiver contained a 36,719-byte Tree, and 137 records
over the cutoff; ripgrep's 860 metadata records all fit the cutoff.
Small-read coalescing did not meet the preregistered ~10% whole-CLI
gain. The ordinary loose point also worsened in five pairs, and loose
deep memory rose from 14,984 to 15,694 KiB median with the native
meter. No default or refactor was adopted. Revisit only if profiling
isolates a larger cost without changing the ordinary loose path.

[Raw samples](METADATA_SMALL_WIRE_EXT4.csv) and
[replayable experiment](METADATA_SMALL_WIRE_EXPERIMENT.patch).
After separately building the base and patched executable, run
`python3 scripts/grouped-metadata-small-read-holdout.py BASE TRIAL RAVEL_GIT RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 8`.
The exact source pins and portable/wide child construction are in the
script. The test receivers are disposable; this probe doesn't retire
or rewrite any live data.
