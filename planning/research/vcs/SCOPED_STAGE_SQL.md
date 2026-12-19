# Reuse prepared statements inside a scoped stage

The guarded transaction now prepares each index statement once for the
selected row batch. It keeps the order of additions and removals,
compare-and-swap and index generation, while eliminating repeated SQL
compilation. Worktree discovery, exact payload capture, validation and
durability are unchanged.

A real CLI fixture reconciled a committed 8,192-path scope with half its
paths removed, half edited and 512 additional files. New payloads were
warm in the pool before timing. Before each empty-index measurement,
the harness cleared the index. The already-staged control retained the
same removals and additions, so its receipt correctly reported no new
removals on the repeat. Exact per-case receipts and a final deep check
matched in every arm.

| 8,192-path case | Median wall | Median CPU |
| --- | ---: | ---: |
| Empty index | 149.77→118.56 ms (5/6) | 143.01→112.11 ms (6/6) |
| Already staged | 120.29→99.66 ms (5/6) | 117.58→96.77 ms (5/6) |

Parentheses count favorable pairs. The 128-path control was mixed; no
small-scope or end-to-end commit speed claim. Reproduce with
`python3 scripts/scoped-staging-statements-holdout.py OLD_RAVEL NEW_RAVEL EXT4_SCRATCH --paths 8192`.
[Wide](SCOPED_STAGE_SQL_8192.csv), [narrow](SCOPED_STAGE_SQL_128.csv)
and [exact binary record](SCOPED_STAGE_SQL.meta).
