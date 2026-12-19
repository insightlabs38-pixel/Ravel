# Reuse exact Project export verification

Project materialization already verifies every selected repository's pinned commit, tree and full reachable history before creating the destination. It now carries that exact repository/root/commit/tree proof to the native copy phase rather than doing a second distinct-Blob preflight on the same tree. The native copy still verifies bytes before any destination file link. The corruption test flips bytes after initial deep verification: the copy refuses, leaves the incomplete marker and exposes no incorrect output. Ordinary standalone export still performs its own full preflight.

The 16-file / 32 MiB ext4 fixture avoids one 32 MiB Blob verification read. Across nine rotated pairs, median end-to-end time was 113 vs 103 ms, with seven gains and two slower outliers. Treat this as removal of a redundant verification pass, not a generally guaranteed latency improvement. Reproduce with `RAVEL_MATERIALIZE_BENCH_DIR="$PWD" cargo test --locked --lib compare_preverified_project_copy -- --ignored --nocapture`; the raw three trials are in PROJECT_PREFLIGHT_RESULTS.csv.

An earlier proposed cache for repeated aliases was rejected: the Project manifest requires unique repository identities within one composition. No relaxation was made to enable that optimization.
