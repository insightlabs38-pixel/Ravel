# Hold broad codec-context reuse in log traversal

The proposal reuses a Zstd decoder across verified Commit reads in
ordinary and path-scoped logs. A one-entry unfiltered query keeps the
old reader. Closure checks, prefetch, edge and output budgets, and
verified object identity are unchanged. The exact patch is **not applied**.

Three eight-pair CLI cohorts on warm Linux ext4 compared the installed
`05c4845` full executable against the refined optimized binary. Actual
355-Commit Ravel and 291-Commit portable ripgrep histories each used
loose and grouped repositories. All 768 stdout observations matched
their mode's baseline bytes, including path hits, misses, and limit one.
Focused graph, query, Git and remote comparisons, strict lint and
no-default compilation passed. Initial unrefined measurements are
separate and not mixed into the refined results.

| Independent native child meter, median | CPU before → trial | RSS before → trial |
| --- | ---: | ---: |
| Ravel grouped DAG | 11.62 → 8.20 ms | 12.41 → 12.66 MiB |
| Ravel loose path hit | 15.13 → 11.98 ms | 11.41 → 11.35 MiB |
| ripgrep grouped DAG | 11.77 → 8.67 ms | 12.04 → 12.32 MiB |
| ripgrep loose path miss | 14.84 → 16.50 ms | 11.26 → 11.25 MiB |
| ripgrep loose limit one | 3.94 → 4.71 ms | 10.66 → 10.85 MiB |

The ripgrep loose limit-one CPU repeat also rose (3.44 → 3.89 ms)
despite selecting the old reader. The other tiny arms were stable or
faster. The loose miss result also reversed earlier gains. These pairs
do not isolate whether the small-query movements are code layout or
environment effects, so the broad default is held. Revisit an exact
grouped long-walk-only variant; retain the unfiltered and loose controls.

[Replayable patch](LOG_DECODE_REUSE_EXPERIMENT.patch) ·
[binary digests](LOG_DECODE_REUSE.meta) ·
[independent CPU/RSS pairs](LOG_DECODE_REUSE_INDEPENDENT.csv) ·
[refined first](LOG_DECODE_REFINED_MATCHED.csv.gz) and
[repeat](LOG_DECODE_REFINED_REPEAT.csv.gz) ·
[initial first](LOG_DECODE_INITIAL_MATCHED.csv.gz) and
[repeat](LOG_DECODE_INITIAL_REPEAT.csv.gz). The Python parent creates a
high RSS floor in the initial/ordinary CSVs; only the independent
native child measurements support a memory estimate.

Reproduce with `python3 scripts/log-codec-holdout.py OLD NEW RAVEL_GIT
RIPGREP_GIT EXT4_SCRATCH --native-meter COMPILED_METER`; build the meter
from `scripts/s3-holdout-child-usage.c`. The ripgrep fixture adds one
deterministic portable tip after removing a symlink, without removing
any ancestors.
