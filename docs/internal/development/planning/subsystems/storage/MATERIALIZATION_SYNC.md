# Directory barriers in standalone export

The worktree exporter still checks the entire selected tree and Blob bytes before it creates the destination, and verifies every individual copy again. Every published file is synced before its no-clobber hard link. Directory syncs and capability opens are now reused within consecutive entries under the same parent. The final dirty parent is synced before removing the already-durable incomplete marker. A process cut between installing the first file and flushing its parent leaves the marker intact, and a second export cannot overwrite the incomplete directory.

This does not change ordinary checkout, repository ref transactions, worktree journals, or the portable snapshot format. The process-cut fixture does not model sudden power loss. Directory grouping is an optimization for a fresh marked export, not a reason to reduce the barriers on live branch mutation.

Reproduce the ext4 profile with:

```sh
RAVEL_MATERIALIZE_BENCH_DIR="$PWD" cargo test --locked --lib directory_sync_comparison -- --ignored --nocapture
RAVEL_MATERIALIZE_BENCH_DIR="$PWD" RAVEL_MATERIALIZE_BENCH_SPREAD=1 cargo test --locked --lib directory_sync_comparison -- --ignored --nocapture
```

Each of three rotated pairs exported 513 exact files, preserving executable modes. Dense (512 in one directory) median fell from 904 to 521 ms. The spread profile puts one file in each of 512 directories; timing changes went both ways with no reliable benefit. Raw timings and the case label are in MATERIALIZATION_SYNC_RESULTS.csv. The earlier prototype that retained an owned parent string across entries consistently lost in the spread fixture; the accepted stream uses a lookahead over adjacent entries instead.
