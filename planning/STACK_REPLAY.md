# Replay a linear history into an inactive branch

```sh
ravel replay-stack --base OLD_BASE --source SOURCE_TIP --onto NEW_BASE --into NEW_BRANCH \
  --committer-name NAME --committer-email EMAIL
```

Ravel captures all three inputs as exact commit IDs. It replays the linear, first-parent sequence after the old base, with a limit of 128 commits. Each new commit uses one parent in the replacement sequence, preserves the source author and message, and records the supplied committer. The new branch and all per-commit source/parent receipts publish in a single transaction after deep byte verification. The previous branches, active workspace, staging index and files are unchanged.

Destination names must be fresh and inactive. A merge in the range, incompatible path change, already-present/empty delta or content conflict refuses without publishing even the clean prefix. Some verified detached objects may remain; there is no destructive cleanup or hidden overwrite. This is not in-place history rewriting or interactive rebase, and it never needs to force-push.
