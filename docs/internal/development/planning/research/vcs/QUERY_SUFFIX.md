# Checked path suffix memo: hold the default

[Git's first-parent changed-path graph](https://git-scm.com/docs/git-commit-graph)
uses a persisted filter for path history. This experiment instead caches
one verified literal suffix projection per tree depth in a single native
query. It does not change the object format, persist a filter, reduce the
work budget, or skip the first exact Tree check for a projection. Ordinary
path lookup shares the same checked Tree-child primitive in the candidate.

Eight alternating optimized trials used 1,536 synthetic commits. Median
latency for regularly shared suffixes was 42.88 → 36.27 ms (8/8 faster);
the deliberately disjoint case was 42.41 → 41.98 ms (4/8). Synthetic
nested misses were 38.55 → 33.19 ms (8/8); the shallow control moved
by 1.23 ms despite not taking the candidate cache. Results were byte-exact.

The real independent ext4 holdout used 242 linear development commits,
three source paths plus deep-miss and shallow controls, Git 2.56.1, and
six balanced rotations. Every native/Git result had the same timestamp
and subject multiset. Git stayed faster in all five median comparisons.
The warm native codec path moved 22.47 → 20.94 ms (4/6 wins), but the
real nested negative case moved 23.42 → 27.39 ms (2/6 wins).
The CI note median was lower but only won three pairs. This is not robust
enough to change the default. Treat the local/synthetic gains as a lead,
not a typical CLI speed claim.

[Candidate source](QUERY_SUFFIX_EXPERIMENT.patch),
[real data](QUERY_SUFFIX_GIT_EXT4.csv),
[synthetic data](QUERY_SUFFIX_SYNTHETIC_EXT4.csv), and
[reproducer](../../../../../../scripts/history-suffix-holdout.py). The patch is
as tested against 4d5971e. It adds a separate ignored same-binary holdout
under the history query unit tests. No production query code was changed.
