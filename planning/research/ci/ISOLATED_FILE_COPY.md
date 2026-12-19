# R48: kernel copy for large isolated task files, held

The replayable Linux candidate uses bounded `copy_file_range` only above
1 MiB, with exact stream fallback from the current offsets. No hard links
or explicit reflinks. The native independent-file, executable-mode and
cancellation test passed. It was **not** enabled in production.

Eight alternating optimized pairs per case used the real 9,276,574-byte
Ravel package as the large file, a mixed tree with 128 smaller files and a
small-only control. Four workers created identical exact native artifacts
in every pair and did not change the captured source. Whole CLI medians:

| Filesystem, input | Wall before → candidate | Wall wins | CPU before → candidate |
|---|---:|---:|---:|
| ext4, large | 73.3 → 75.1 ms | 2/8 | 57.5 → 54.4 ms |
| ext4, mixed | 175.6 → 185.0 ms | 2/8 | 87.1 → 80.6 ms |
| ext4, small | 163.2 → 157.5 ms | 3/8 | 64.0 → 59.9 ms |
| tmpfs, large | 67.6 → 69.5 ms | 4/8 | 96.6 → 88.7 ms |
| tmpfs, mixed | 61.6 → 62.0 ms | 4/8 | 78.0 → 76.9 ms |
| tmpfs, small | 38.3 → 37.9 ms | 4/8 | 41.8 → 41.7 ms |

RSS medians unchanged. Some CPU savings do not justify the observed ext4
wall regressions on actual isolated execution, and storage savings were
not established. Revisit only with a different workload/FS capability
gate and explicit same-volume extent accounting.

Reproduce from base `57a4bc10ed26532af8511c583ef21fb99c4b03cb04ca313a80b0084384ca8a1b`
and [the exact untaken patch](ISOLATED_FILE_COPY.patch) using
`python3 scripts/isolated-file-holdout.py BEFORE AFTER ACTUAL_PACKAGE SCRATCH`.
See [ext4](ISOLATED_FILE_COPY_EXT4.csv) and [tmpfs](ISOLATED_FILE_COPY_TMPFS.csv)
rows. Candidate SHA-256
`f9a149917f573b2229e9c058563d270f0156c7b4593fff68bb6235d75`. Kernel
[copy interface](https://man7.org/linux/man-pages/man2/copy_file_range.2.html).
