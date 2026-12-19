# Warm catalog lookups during cold index opens

A cold live Blob pack previously loaded its index while holding the locator
and reader-cache mutex. It now releases that mutex before opening the
immutable file. A separate cold-open gate allows one transient index load
and coalesces duplicate opens. A warm reader still reads its committed row
and rejects changed size/count; the exact payload validation, old pack
retention, cache limits and relayout semantics are unchanged.

A deterministic thread test pauses one cold open; the unrelated warm
reader must complete before release and the second cold caller must share
the same reader. Recovery/route switch tests and native live pack/shared
pool suites remain unchanged.

The optimized **same-binary lock-boundary model** compares a mutex around
the whole lookup with the split boundary, not two exact program revisions.
Each host run used an existing warm pack and eight 8,192-record cold packs,
64 synchronized batches of 128 warm lookups, actual bounded index loads
and an exact cold payload receipt per mixed batch. Eight AB/BA pairs per
filesystem; timings are the warm **locator**, not the subsequent Blob read.

| Scratch | Load | Median pair p99.9 by variant (serialized → split) | Faster pairs |
|---|---|---:|---:|
| ext4 | mixed | 457.4 → 54.6 µs | 8/8 |
| tmpfs | mixed | 465.1 → 163.5 µs | 7/8 |
| ext4 | warm only | 63.3 → 44.4 µs | 3/8 |
| tmpfs | warm only | 121.3 → 102.2 µs | 6/8 |

Mixed median p50 was about 3–3.5 µs in both arms. Maximum sample times and
individual batch totals remained noisy; this is removal of a real locking
dependency and a sub-operation tail improvement, not a worst-case or whole-
workload guarantee. [ext4](PACK_COLD_CONTENTION_EXT4.csv) and
[tmpfs](PACK_COLD_CONTENTION_TMPFS.csv) retain every row.

`TMPDIR=DISPOSABLE_SCRATCH cargo test --locked --release --all-features --lib warm_locator_during_cold_index_holdout -- --ignored --nocapture`.
Optimized test executable SHA-256:
`e05215c9e47e20492d4b4803ed2391dd2400c4a2f872573809d98a93d9259aff`.
