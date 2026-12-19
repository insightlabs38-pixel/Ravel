# Held: skip an already verified exclusion closure in typed ranges

The prototype computes the same `ancestors(B) - ancestors(A)` results
without building the common portion a second time. It strictly checks
all of A's closure before skipping any of it. A missing parent is still
an error even for equal anchors. A criss-cross-style merge with a
separate root kept every nonexcluded side parent.

We ran ten order-alternated optimized CLI pairs for each of nine cases:
a selected real 290-commit ripgrep history and a 641-Snapshot Project
with a divergent 31-Snapshot ref. All 180 exact CLI receipts matched,
and the focused four native repository-query tests passed. Results did
not justify a default: equal Project refs were 12.02→11.46 ms wall,
7/10 pairs; the common recent Project case was essentially flat in
the medians and won only 3/10; the wide Project median was
15.20→16.14 ms, 4/10. Repository cases were mixed as well. Full
`ancestors` controls did not improve. The graph remains unchanged.
This is not evidence that avoiding the repeated set walk cannot help
under a different I/O or history shape.

[Raw pairs](RANGE_VERIFIED_EXCLUSION.csv) and [replayable source patch](RANGE_VERIFIED_EXCLUSION.patch)
over exact `295de284157f513991d98ec2f93b4e9af6593f63d263a65849caa57b26c41293`.
Run `python3 scripts/range-verified-exclusion-holdout.py STOCK RAVEL RIPGREP_BARE SCRATCH --pairs 10`
with the pinned `compat-holdout` fixture.

The optimized candidate stamps source content hash `668cc838f5129fdd8327fdf3d922161150aba298ff1994e9e3c53c1c7e5908fc`;
binary SHA-256 `40ec00495dec0f7e6e7fbdb45cf846287f25a2a27132d287f7b921216381ef10`.
