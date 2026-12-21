# Parallel private clone population

Only new native filesystem clones with at least 512 objects use up to four
workers. The inventories are partitioned across disjoint physical directory
shards. Each worker still verifies every full native object and runs its
durability barriers. A shared counter enforces the same logical transfer
budget; the caller joins every worker before checking the exact destination
closure and publishing the ref and complete directory. Small or single-CPU
clones, live pushes/fetches and S3 keep serial object population. A worker
creation limit falls back to the caller's thread for that shard range.

## Ext4 confirmation

Six alternating fresh clone pairs per case, excluding fixture setup and
independent deep verification. Baseline `b2e5797` and optimized unstamped
candidate are recorded in [the reproducer](../../../../../../scripts/clone-population-holdout.py).
The source pin is the real 242-commit `b2e5797` history. For every pair the
native receipt and independent digest of all checked-out paths, modes and
bytes matched; independent deep verification passed after each timing.

| Case | Objects | Median before → after | Faster pairs |
|---|---:|---:|---:|
| Real Ravel history | 3,221 | 10.51 → 5.54 s | 6/6 |
| Many 1 KiB files | 1,043 | 2.19 → 1.37 s | 5/6 |
| Mostly small plus four 4 MiB files | 532 | 1.40 → 0.82 s | 6/6 |
| Four 8 MiB files (serial control) | 6 | 159 → 153 ms | 4/6 |
| Tiny repository (serial control) | 16 | 41.4 → 46.5 ms | 0/6 |

The initial tiny control looked worse even though it did not start workers.
A separate 20-pair repeat was 41.2 → 40.5 ms (10/20 wins, one 137 ms
candidate spike); running the same baseline on both sides gave 41.8 → 42.8 ms.
No small-repository gain is claimed. Real-history median CPU was 1.04 → 1.23 s,
median RSS was 13.1 MiB on both sides, and allocated metadata stayed 40,878,080
bytes. This trades some CPU for throughput, not smaller storage or Git pack
parity. The mixed fixture had small ext4 allocation variations despite exact
logical bytes.

A 520-file process cut before ref publication left no visible clone, then
retried exactly. A separate explicit four-worker fixture independently
verified all 531 records and refused corrupted input. Existing native bundle,
local remote and transfer regressions and strict all-feature lint passed.
No file-sync reduction, new storage format, or power-loss claim.

Raw evidence: [rotation](PARALLEL_CLONE_RESULTS.csv) and
[tiny controls](PARALLEL_CLONE_SMALL_CONTROL.csv). Exact measured full binaries:
baseline `c345b4851c1eda43a2f58d87d6555eb9ce80e2790388eb31d2f3b4752baaed2b`
and candidate `fb6ab1000fd1bb4f4615ffc7129eda08ed01729a7ffe64e302ce39c20d8b09a5`.
