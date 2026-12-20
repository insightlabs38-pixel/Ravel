# Hold initial inventory folding for ordinary filesystem clones

The packed receiver already matches the exact source inventory during
the deep initial ref verification. This ordinary-clone candidate uses
the same single deep walk and drops the earlier shallow destination
walk. Both paths keep every payload check, the new-ref transaction,
both publication cuts and the same working-tree preparation. No
shared-pool, Project clone or ordinary transfer behavior is changed
by the experiment's scope.

Two independent optimized executables tested Ravel (355 Commits),
portable ripgrep (291 Commits), a 72 MiB Blob and a tiny whole clone.
Both larger histories were separately repeated. All 72 clones matched
typed receipts, deep verification, working bytes/modes, schema floor
10 and occupied metadata blocks; 216 command rows include point plus
deep post-clone controls. Focused tests covered failed verification
after a destination Commit was removed from private staging, true
process cuts, dirty copy/exchange and 11 writable Project cases.

| Fresh clone median on ext4 | Wall ms, base → fold | CPU ms, base → fold |
| --- | ---: | ---: |
| Ravel first | 3,639 → 3,331 | 1,117 → 1,287 |
| Ravel repeat | 3,212 → 2,790 | 1,341 → 1,261 |
| ripgrep first | 606 → 757 | 302 → 257 |
| ripgrep repeat | 674 → 579 | 286 → 260 |
| 72 MiB Blob | 301 → 350 | 214 → 269 |
| Tiny | 23.3 → 22.5 | 8.88 → 8.78 |

Native child RSS medians stayed close (roughly 12–14 MiB).
The real pair directions disagree and the large-Blob control regressed.
Do not change the ordinary default. Separate copy and flush, ref
verification and working-tree materialization costs before opening a
new variant. The accepted packed receiver is not changed.

[Patch](PLAIN_CLONE_INITIAL_INVENTORY_EXPERIMENT.patch) ·
[first cohorts](PLAIN_CLONE_INITIAL_INVENTORY_EXT4.csv) ·
[repeat](PLAIN_CLONE_INITIAL_INVENTORY_REPEAT_EXT4.csv).
Replay the patch on `136aa94b145fea42931ac59e3e0bd7d2db1316eb0f5cd2d79b024a0cfdeeabad`.
Optimized binary hashes: baseline
`2e3f335e00c8f9239be4487913e375e7524990b6c33e73196e81f9abfaa7ee76`,
candidate `1ae3ea581d25306789d53c1c557b0c50f9c2b5593765f9beb3bee3612e30eb41`.
Run `python3 scripts/packed-ref-fold-holdout.py OLD NEW RAVEL_GIT
RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 6 --ordinary`; append
`--reverse-first ravel ripgrep` for the opposite-order repeat.
