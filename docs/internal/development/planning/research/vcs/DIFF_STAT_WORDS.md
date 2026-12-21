# Bounded word masks for dense, exact diff statistics

After the existing sparse probe, eligible dense stats use word masks
to compute the same longest common subsequence length faster. The
mask buffer is capped at 128 KiB and smaller work stays on the rolling
row. The byte and matrix admission limits, exact verification, omission
behavior and full patch traceback are unchanged. No new feature flag
or format is required.

This follows the row-difference formulation in [Allison and Dix](https://www.cantab.net/users/mmlist/ll/Publications/1986IPL/).
[Crochemore et al.](https://doi.org/10.1016/S0020-0190(01)00182-X)
and [Hyyrö](https://trepo.tuni.fi/bitstream/10024/119236/2/mining_bit_parallel%20_LCS_length_algorithms_2017.pdf)
motivated the packed alternative. The [2025 small-alphabet work](https://doi.org/10.1016/j.ipl.2025.106579)
uses conditions not assumed for interned source lines. The implementation
uses portable unsigned words and checked cross-word carries and borrows.

Native tests compare the word result with the rolling row across 63/64/65
and 127/128/129 boundaries, varied alphabet sizes and repeated lines.
Exact JSON, canonical full patches, source and oversize controls passed,
alongside strict lint and no-default compilation. An independent
seeded arithmetic check agreed on 1,008 cases.

| Median whole-command CPU | Old matrix | Rolling row | Word masks |
| --- | ---: | ---: | ---: |
| Actual Ravel 78-path stats | 18.69 ms | 13.72 ms | 11.98 ms |
| Ravel reversed-order repeat | 20.89 ms | 14.12 ms | 12.42 ms |
| Actual ripgrep 24-path stats | 7.74 ms | 5.97 ms | 5.45 ms |
| Dense Rust lines, repeat | 5.40 ms | 4.35 ms | 3.94 ms |

All 504 outputs agreed across rotating three-arm cohorts on Linux
ext4. Ravel RSS stayed about 12 MiB with either new implementation,
versus about 15.5 MiB with the matrix. The first tiny runs varied
at the process level; the reversed repeat and full-patch, sparse
and one-sided controls showed no recurring word-path slowdown.

[Ravel samples](DIFF_STAT_WORDS_RAVEL_EXT4.csv) ·
[Ravel repeat](DIFF_STAT_WORDS_RAVEL_REPEAT_EXT4.csv) ·
[ripgrep holdout](DIFF_STAT_WORDS_RIPGREP_EXT4.csv) ·
[binary digests](DIFF_STAT_WORDS.meta).
Use the rolling-row reproducer, adding `--word-variant WORD_BINARY`
and, for the independent Git source, `--ripgrep-history`. The 12 rounds
use all six orders twice; `--reverse-first` reverses the starting order.
