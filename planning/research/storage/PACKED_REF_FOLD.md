# Exact packed-clone publication in one verified inventory walk

Fresh packed filesystem clone used to deep-check the destination against
the source inventory and immediately perform a second deep verification
for the initial branch write. Initial publication now compares every
typed object and count during the normal deep destination walk. It
still checks every reachable byte, uses the same expected-ref transaction,
and requires a new private destination and existing READY/cut boundaries.
No source inventory serves as a cached verification or publication token.
Ordinary clone, public branch updates and archive restore are unchanged.

Before the ref moves, native tests refuse missing, extra and wrong-kind
inventory entries. Wide and tiny packed filesystem clone cuts, normal
stale and concurrent refs, native archive restore, and portable bundle
cases passed. Strict lint and no-default compilation passed.

| Six pairs per acquisition, ext4 | Existing packed median | Folded median | Wall wins | CPU median |
| --- | ---: | ---: | ---: | ---: |
| Ravel, 355 commits, initial | 1.090 s | 0.948 s | 4/6 | 680 → 570 ms |
| Ravel, same history, independent repeat | 1.005 s | 0.844 s | 5/6 | 620 → 493 ms |
| ripgrep, 291 commits | 187.25 ms | 180.08 ms | 4/6 | 115.43 → 104.18 ms (6/6) |
| 72 MiB single Blob | 316.86 ms | 309.50 ms | 4/6 | 218.84 → 211.07 ms |
| Tiny | 26.65 ms | 25.38 ms | 3/6 | 10.08 → 9.70 ms |

All 180 observations in the initial and repeat cohorts have identical
checkout bytes and modes, transfer receipts, deep logical inventories,
schema floors and repository allocations within the comparison.
These results support faster complete Ravel clone and lower ripgrep
clone CPU; one large Blob and tiny are controls, not a general speed win.

Immediate post-clone verification was noisy: the first ripgrep median
was 22.77 → 27.31 ms. On the *same prewarmed receiver* for both binaries,
the separate 12-pair repeat was 22.26 → 22.59 ms for ripgrep and
96.14 → 98.02 ms for Ravel. Resident deep verification was roughly
0.5 MiB higher in those settled comparisons. Neither independent verify
nor point reads are claimed to improve. The initial and follow-up cohorts
remain separately available.

[Initial samples](PACKED_REF_FOLD_FIRST_EXT4.csv) ·
[Ravel repeat](PACKED_REF_FOLD_REPEAT_EXT4.csv) ·
[Same-receiver controls](PACKED_REF_FOLD_SETTLED_EXT4.csv).
Reproduce with
`python3 scripts/packed-ref-fold-holdout.py OLD NEW RAVEL_GIT RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 6`;
append selected fixture names and `--settled` for the read-only control.
The exact prior source is `1fb7cb10fa2d12d612387d0c9b543012d6c9e7e5d12768ebdf3507e7f4568bbf`;
independently built optimized executables had SHA-256
`1dd8b24ed4ff0f396287d0b3e2c243d99397c6af23a058838d35ac9098492258` and
`bc7a99a730d887e9739e264a2a5e5b90cc5ed500024cced7a4087c723537ece3`.
