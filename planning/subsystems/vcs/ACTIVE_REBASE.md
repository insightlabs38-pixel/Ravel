# Journaled active-branch rebase

`ravel rebase --base BASE --onto TARGET` rewrites the current branch's
nonempty linear first-parent range after BASE, up to 128 commits. TARGET is
an exact revision, not a moving checkout. The original commits remain
retained. No other ref, remote ref, Change identity or Project pin moves.

The ordinary stack planner constructs and verifies all new commits before
opening a worktree intent. Source author/message and exact per-step choices
are preserved. A merge commit, already-present delta, missing or extra
resolution, staged edit, or obstructing working path refuses without
publishing the branch. A conflict names the source and paths; rerun using
`--resolve SOURCE_ID:PATH=ours|theirs|base` for each required choice.
`ours` is the destination state at that step. This is not an interactive
editor or an editable conflict draft.

A changed-file rewrite records SQLite v16 evidence before touching the
worktree; a file-identical rewrite publishes atomically with its receipt.
The executor recomputes every exact source replay, verifies the immutable
chain and requires the captured old branch and index before finishing.
`rebase --pending` or `--continue` inspects or finishes the exact intent.
`--abort` is allowed only before file application. Older binaries refuse
the new schema. There is no implicit force push.

Use `op show ID` for the full before/after recipe and `op undo ID` for a
compensating child commit that restores the previous tree without erasing
history. The independent `replay-stack` command still prepares a fresh
inactive branch without changing any existing ref.
