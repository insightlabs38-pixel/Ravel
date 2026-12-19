# One verified logical object inventory

Bundle and S3 inventory capture exact typed object IDs from the existing authoritative repository verifier rather than walking object metadata twice. Limits, priority and depth accounting remain those of the verifier. A deeper path to an already visited tree is still checked. The emitted inventory remains sorted by full ID, with exactly one accepted kind per ID.

Incremental receive/fetch inventory uses the same walk in deep mode for its existing base, so it does not trust known local Blob names or envelopes alone. The local receiver test corrupts one old Blob without changing the length; it refuses before publishing a ref and works after restoring the original file. This is not a format change.

```sh
RAVEL_INVENTORY_BENCH_DIR="$PWD" cargo test --locked --lib inventory_comparison -- --ignored --nocapture
```

The contained ext4 profile rotates the previous duplicate walk and the single verified inventory across 96 revisions and 1,216 objects. The sorted identities matched in every round. Median warm time was 49.84 ms versus 32.39 ms (35% less); one heavily slowed round was nearly neutral and retained in the CSV. This is a walker-only benchmark, not a remote latency or cold-cache result.
