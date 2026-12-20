# Exact diff statistics without a traceback matrix

Stats need only the longest common subsequence length. Inside the
existing matrix cap, the exact counts now use one rolling row sized
to the shorter trimmed input. An admitted one-sided comparison needs
no row or line interning. Full patches retain their existing matrix
traceback and tie rules. Existing sparse probes, oversized omissions,
binary checks and limits are unchanged.

Focused tests compare stats against the existing edit script for all
pairs of sequences through four repeated/unique lines, a million-cell
boundary, binary and oversize cases. Graph-facing diff, JSON and
Change split tests, strict lint and no-default compilation passed.

Two rotated eight-pair cohorts on optimized Linux ext4 compared the
installed `37b6560` package with the trial using an independent native
child meter. All 192 outputs matched byte-for-byte. The real Ravel
comparison spans 16 commits and 78 changed paths. An independent
Git shape count found 38 one-sided, 20 ordinary smaller, 17 possible
wide matrix candidates before the sparse probe, and three beyond the
matrix cap. The dense control uses lines from two actual Rust source
files; the sparse, patch, tiny and one-sided controls retain exact
output and show no recurring regression.

| Median CPU / peak RSS | First base → one row | Repeat base → one row |
| --- | ---: | ---: |
| Real Ravel revision stats | 19.91 → 14.01 ms / 15.52 → 11.73 MiB | 18.06 → 14.71 ms / 15.47 → 11.79 MiB |
| Dense Rust stats | 5.19 → 4.52 ms / 13.86 → 11.36 MiB | 5.25 → 4.43 ms / 13.70 → 11.29 MiB |
| Dense full patch | 6.31 → 5.67 ms / 13.73 → 13.64 MiB | 5.66 → 5.64 ms / 13.76 → 13.67 MiB |
| Sparse stats | 3.81 → 3.92 ms / 11.51 → 11.32 MiB | 3.77 → 3.77 ms / 11.39 → 11.38 MiB |

[First samples](DIFF_STAT_ROLLING_ROWS_EXT4.csv) ·
[repeat](DIFF_STAT_ROLLING_ROWS_REPEAT_EXT4.csv) ·
[binary digests](DIFF_STAT_ROLLING_ROWS.meta).
Run `python3 scripts/diff-stat-row-holdout.py OLD NEW RAVEL_GIT
EXT4_SCRATCH NATIVE_METER`; use
`scripts/s3-holdout-child-usage.c` for the meter and
`--reverse-first` for opposite initial order. RSS is process peak, not
a direct measure of matrix allocation. No improvement is claimed for
full patch generation.
