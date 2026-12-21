# Staged diff overlay: held

An ordered explicit-index overlay avoided cloning the committed map
before staged comparison, while preserving ordinary full Tree mapping,
payload verification and global rename ambiguity. Focused diff, index
and status tests, strict all-target lint and no-default check passed.
All 162 three-way cohorts were exact against the incumbent outputs
(ordinary before and after, plus selected rows), on Linux/ext4 with
two independent nine-round rotated acquisitions.

| Staged workload | Full wall median (ms) | CPU median (ms) |
| --- | ---: | ---: |
| Actual Ravel source, first acquisition | 4.98 → 4.81 | 4.89 → 4.71 |
| Actual Ravel source, repeat | 4.73 → 4.38 | 4.65 → 4.29 |
| 3,072 files, 47 staged | 7.94 → 7.03 | 7.79 → 6.86 |
| All 3,072 files staged | 60.17 → 60.35 | 60.04 → 60.13 |
| Six 2 MiB files, first acquisition | 13.12 → 12.90 | 13.04 → 12.79 |

The sparse wide case won 7/9 comparisons, but a second meaningful
cohort did not reach the preregistered roughly 10% bar. Whole working
and revision controls were mixed. Keep the ordinary staged route, and
revisit only with evidence that committed Tree projection can be
bounded without losing exact rename and refusal behavior.

Reproduce from the [replayable patch](STAGED_DIFF_OVERLAY.patch) with
`python3 scripts/diff-path-holdout.py OLD NEW RAVEL_GIT EXT4_SCRATCH b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428`;
repeat with `--dense-wide`. [Sparse raw](STAGED_DIFF_OVERLAY_SPARSE.csv),
[dense raw](STAGED_DIFF_OVERLAY_DENSE.csv). Optimized binary SHA-256:
old `9b99bc4e59dcf735a9549c7ce2f3b106959771ac61d46829d12e47f8e68167f2`;
candidate `35f6b68562948a62606316022974eea55a4bcf3e00c8dc7e84f209bf3622337c`.
