# Replay a linear history into an inactive branch

```sh
ravel replay-stack --base OLD_BASE --source SOURCE_TIP --onto NEW_BASE --into NEW_BRANCH \
  --committer-name NAME --committer-email EMAIL
```

Ravel captures all three inputs as exact commit IDs. It replays the linear, first-parent sequence after the old base, with a limit of 128 commits. Each new commit uses one parent in the replacement sequence, preserves the source author and message, and records the supplied committer. The new branch and all per-commit source/parent receipts publish in a single transaction after deep byte verification. The previous branches, active workspace, staging index and files are unchanged.

Destination names must be fresh and inactive. A merge in the range, incompatible path change, already-present/empty delta or unresolved content conflict refuses without publishing even the clean prefix. Some verified detached objects may remain; there is no destructive cleanup or hidden overwrite. This command never rewrites a branch. Use [active-branch rebase](ACTIVE_REBASE.md) only when you intend to change the current branch tip; neither command needs to force-push.

For content conflicts, supply one exact side per conflicting path and source commit, for example `--resolve SOURCE_COMMIT_ID:src/file=theirs`. Use the full source commit ID reported by the refusal. The same path can have different choices at different commits. The choices are `ours` (onto plus earlier replayed steps), `theirs` (the selected source revision), and `base` (that source commit's original parent). Incomplete, duplicate, out-of-range and nonconflicting choices refuse. An empty resolved delta is still not silently skipped. The new branch, source mappings, and actual choices are recorded together; the choices are visible in `ravel --json op show ID`. No worktree conflict markers or partial branch are written.

The planner walks three ordered immutable file maps together instead of building a separate path union. It keeps the existing file/mode choices, content synthesis, conflict ordering, and path validation. Optimized isolated plan comparisons over 32,768 nested paths gave 33.19 → 19.18 ms median unchanged and 37.90 → 22.66 ms with disjoint changes. All comparisons returned exactly the original paths/synthesized bytes/conflicts. This is not the full replay command or a metadata-cache result. See `../../research/vcs/MERGE_SCAN_RESULTS.csv`.
