# Checkout-free cache-hit projection: held

The candidate avoided building a private task checkout before a local
replay when one declared root-level ordinary nonexecutable input was
at least 8 MiB. It computed the same framed projection from the already
captured exact source. The complete action key, existing artifact and
replay checks, and eventual private execution after a miss stayed
required. Donors, capsules, dependency consumers, and an empty cache
stayed on the old path.

Exact source `0cecbfa9097f1bce7667dadfd221688eae31675852242653f34356a8b22173c5`.
Independent forced-clean optimized Linux binaries, baseline SHA-256
`84b559fdb9e8bd91bfb8d11818431a7e9516f104060274b67d2f82ad994dd8f4`,
trial `000c0103bfc6d347a8c278775dee60dd8b5e802632a898c3a5e9a4fb95276d21`.
Six alternating pairs on ext4, separate native repositories and actual
trusted-host worker processes; two 10,076,253-byte earlier Ravel archives
as declared inputs to a fan-out/fan-in DAG. The native child meter
reported CPU and peak RSS. All 60 complete Runs agreed on exact pins,
replay expectations, output identities and byte counts. Cold and edited
join exports independently matched their expected full bytes.

| Exact Run | Wall ms, prior → trial | Wall wins | CPU ms, prior → trial |
| --- | ---: | ---: | ---: |
| Cold | 175.67 → 190.15 | 3/6 | 122.30 → 124.36 |
| Same Snapshot/Commit, warm | 94.95 → 88.25 | 3/6 | 81.15 → 64.73 |
| Disjoint edit | 86.85 → 79.54 | 5/6 | 65.01 → 57.32 |
| One declared input edited | 201.53 → 184.25 | 4/6 | 151.54 → 134.44 |
| Revised Commit, warm | 131.09 → 120.74 | 5/6 | 116.36 → 100.36 |

Medians favor a few hit shapes, but none improved wall time by the
preregistered ~15%, and same-Commit CPU went the right way in only
three pairs. Cold measurements were noisy despite the fast path being
off for an empty local cache. No default change. Exact targeted source
projection, task cache, parallel DAG, cross-Project/capsule and artifact
usage tests passed, as did strict and no-default checks. Next test only
after profiling more material work, for example verified source
acquisition shared by several replayed tasks; don't weaken exact
source, executable or artifact checks.

[Paired data](DIRECT_PROJECTION_REPLAY_EXT4.csv) ·
[Replayable source and harness](DIRECT_PROJECTION_REPLAY_EXPERIMENT.patch).
Apply to the exact source, separately clean and build each optimized
variant, then run
`python3 scripts/direct-projection-replay-holdout.py BASE TRIAL ARCHIVE NATIVE_METER EXT4_SCRATCH 6`.
The opaque fixture was the [v16 full archive](../../qualification/LOCAL_PACKAGE.md#earlier-private-full-build-a977bce).
