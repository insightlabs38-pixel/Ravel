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

## Where ordinary clone spends its time

One identical instrumented executable ran both arms with tracing off
and on. Four pairs per fixture agreed on the exact clone, checkout
modes, deep verification and allocation. Phase medians below are from
the traced arm, not speedup claims. Copy/flush includes source reads and
checks, creating independent records and all payload and shard barriers.

| Fixture | Full clone | Copy and flush | Destination inventory | Deep verify and ref | Worktree |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ravel | 3,651 ms | 2,763 ms | 57 ms | 77 ms | 465 ms |
| ripgrep | 624 ms | 492 ms | 12 ms | 19 ms | 55 ms |
| 72 MiB Blob | 295 ms | 125 ms | <1 ms | 29 ms | 120 ms |
| Tiny | 23.2 ms | 2.7 ms | <1 ms | 2.6 ms | 3.9 ms |

Copy and flush were 76% and 79% of the median per-run share on the two
real histories; removing only the shallow walk targets a much smaller
phase. The 72 MiB case shifts toward worktree copying. Trace on/off
timings were noisy, so phase shares identify where to investigate and
do not attribute time to individual syscalls. Do not relax verification
or barriers; compare packed layout or measured writer placement
instead of repeating the ref-folding trial.

[Instrumentation patch](PLAIN_CLONE_PHASE_INSTRUMENTATION.patch) ·
[Phase observations](PLAIN_CLONE_PHASE_OBSERVATIONS.jsonl) ·
[Off/on controls](PLAIN_CLONE_PHASE_CONTROL.csv). Apply to `37b6560`
and build one optimized all-feature executable (measured SHA-256
`9a0c739180966151747da0449e94625577fae28c5106058c831d26a50a701742`).
Run `python3 scripts/plain-clone-phase-holdout.py BIN BIN RAVEL_GIT
RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 4 NEW_PHASE_JSONL --ordinary`.
