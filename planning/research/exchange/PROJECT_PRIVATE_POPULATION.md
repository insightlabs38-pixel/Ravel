# Wide private Project population

Raw, compact and thin Project imports reuse the standalone bounded ingress
reader; local bank imports copy exact object shards concurrently instead.
A component with fewer than 512 records stays serial. Workers are bounded
by available CPUs and four, use distinct directory shards for bank copies,
and join before the destination closure is verified. Prior component bytes
remain charged to the aggregate decoded-data limit. This does not change
a live object bank, outbound transfer, network code, physical format, or the
validated private whole-destination publication barrier.

Six AB/BA pairs per route on ext4 at the same checkout and toolchain.
The native history consists of 242 Ravel commits and another independently
pinned component (3,224 records, 31,541,305 decoded bytes). Every restore
had the exact original receipt and independently passed deep Project
verification after the source worktrees were removed.

| Route | Median wall before → after | Pairs faster | CPU seconds before → after | Max RSS median before → after |
|---|---:|---:|---:|---:|
| Wide raw archive | 7.239 → 4.141 s | 6/6 | 0.923 → 1.069 | 13.25 → 14.46 MiB |
| Wide compact archive | 7.557 → 3.425 s | 6/6 | 0.887 → 1.033 | 20.91 → 22.56 MiB |
| Wide local bank | 7.986 → 3.863 s | 5/6 | 0.841 → 0.941 | 13.29 → 13.99 MiB |
| Opaque compact archive | 157 → 138 ms | 3/6 | 0.040 → 0.042 | 20.54 → 20.67 MiB |
| Opaque local bank | 98 → 108 ms | 3/6 | 0.031 → 0.038 | 13.29 → 13.29 MiB |

This is a wall-time improvement on the wide, filesystem-limited history;
it costs CPU and some memory. The nine-record opaque archive has no repeatable
gain and stays serial. The bank measurements do not cover remote object
stores. Thin replay and selected-component bank restore are correctness
coverage, not separate performance claims.

Reproduce with `python3 scripts/project-restore-population-holdout.py BEFORE AFTER RAVEL_GIT SOURCE_REV OPAQUE_FILE EXT4_SCRATCH`.
The [input and binary hashes](PROJECT_PRIVATE_POPULATION_EXT4.meta) and
[all 60 measured rows](PROJECT_PRIVATE_POPULATION_EXT4.csv) identify the
recorded run. Build each exact binary in a separate Cargo target or force a
crate rebuild. The driver refuses identical binary hashes.
