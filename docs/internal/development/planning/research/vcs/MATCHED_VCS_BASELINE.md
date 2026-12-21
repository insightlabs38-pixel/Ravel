# Matched native VCS baseline against Git

Exact Ravel `b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428`
(optimized full binary, SHA-256 `c345b4851c1eda43a2f58d87d6555eb9ce80e2790388eb31d2f3b4752baaed2b`),
Git 2.56.1, local ext4. The source was Ravel’s actual 242-commit SHA-256
history, not synthetic independent blobs. Eight alternating warm pairs per
operation include the whole CLI invocation; fixture setup and independent
verification are untimed. [Raw pairs](MATCHED_VCS_BASELINE.csv) include
elapsed nanoseconds and the verified row counts or checkout digest.

| Matched user operation | Git median (range), ms | Ravel median (range), ms |
|---|---:|---:|
| Tracked status, clean | 15.45 (14.26–16.58) | 8.42 (7.89–9.26) |
| Tracked status, three edited files | 15.27 (13.97–16.88) | 8.09 (7.73–9.58) |
| First-parent history, 200 commits | 4.26 (3.76–4.98) | 11.39 (8.88–15.04) |
| Revision diff statistics, 16-commit range | 11.96 (11.17–13.98) | 24.28 (19.07–31.14) |
| Fresh local clone | 135.86 (110.59–153.56) | 8531.61 (6151.47–10662.05) |

- Git tracked status uses `--no-optional-locks` and excludes untracked files.
  Git may use its index/stat cache; Ravel reads exact working bytes. The
  experiment checked identical status paths and staging/working states, not
  identical internal work.
- History matches all 200 complete messages, with different object IDs due to
  the native identity model. Patch-stat report structures and algorithms differ;
  checks compare changed paths, including both sides of a rename.
- Git cloned over its normal local pack transport, with `--no-local` to avoid
  hardlinked object reuse. Ravel used its verified native filesystem remote.
  Fresh clones checked every file’s bytes and executable mode; native deep
  verification and Git strict fsck also ran. Fresh metadata allocated
  1,642,496 B for Git’s packed store and 40,878,080 B for Ravel’s default loose
  pool. These paths offer different internal durability and verification
  contracts. Clone time and storage are gaps, not claims of parity.
- The first large scratch run exceeded the device budget before yielding a
  complete pair. The committed runner deletes intermediate copies before
  timing fresh clones; no incomplete trial contributes to the table.

Reproduce from a local full Ravel checkout and its release binary on ext4:
```sh
python3 scripts/matched-vcs-holdout.py . develop /path/to/ravel /ext4/scratch \
  --pin b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428 \
  --rounds 8
```
The prerequisite `develop` contains that ancestor. All Git worktrees used
for setup and measurement are disposable; the actual source is read-only.

## Refresh on packaged 05c4845: ordinary and grouped fresh receivers

Independent extraction of the full Linux package built from `05c4845`
was used on the *same* 242-Commit source pin above, with Git 2.56.1 and
ext4. Six fresh-clone rounds ran every order across three arms. All
18 receivers matched every tracked path, bytes and executable mode;
native deep verification and Git strict fsck ran outside the timers.
The 200-message, 78-path diff, clean and three-edited-file controls
also agreed in every matched run.

| Whole command | Git median | Native ordinary median | Native packed median |
|---|---:|---:|---:|
| Fresh clone | 110 ms | 2,142 ms | 573 ms |
| Fresh metadata blocks | 1,638,400 B | 40,878,080 B | 11,587,584 B |
| Tracked clean status | 15.34 ms | 8.51 ms | — |
| Tracked edited status | 14.53 ms | 8.99 ms | — |
| First-parent log, 200 commits | 3.34 ms | 9.69 ms | — |
| Diff stat, 16-commit range | 13.04 ms | 31.83 ms | — |

The explicit native packed receiver took about 27% of ordinary native
clone time and 28% of its metadata allocation here. It still took 5.2×
Git's time and 7.1× its allocation. Neither clone timing includes work
to construct or populate its source. Git's packed transfer and Ravel's
verification/durability costs differ, and path-set parity does not
make the diff implementations equivalent. Status, diff and history
numbers are ordinary native only; these samples do not include later
decoder changes.

[Raw paired commands](MATCHED_VCS_PACKED_05C4845.csv) ·
[Executable digest, filesystem and per-clone bytes](MATCHED_VCS_PACKED_05C4845.meta).
Use the original invocation with the exact 05c binary,
`--rounds 6 --compare-packed` and the same ancestor pin.
