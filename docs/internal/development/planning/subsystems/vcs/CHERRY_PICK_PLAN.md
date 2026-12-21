# Exact single-commit replay planning

The read-only replay planner compares the selected commit against its own parent, then applies that change set to the exact active native commit using the same bounded three-way path/text planner as merge. It does not compare merge bases between destination and source, move either branch, write synthesized objects or read dirty working files. A merge source requires an explicit one-based parent; a root source is treated as a change from an empty tree.

This is a planning gate, not a writable cherry-pick. The next step needs a dedicated journal intent with exact replay source and original parent retained by operation history, a resulting commit whose only parent is the current destination tip, and process cuts covering conflict/state/receipt recovery. Do not repurpose merge completion records or silently create a second parent to get a writable demonstration.

### Clean replay execution

```sh
ravel cherry-pick-plan SOURCE [--mainline N]
ravel cherry-pick SOURCE [--mainline N] --committer-name NAME --committer-email EMAIL
ravel cherry-pick --pending
ravel cherry-pick --continue
ravel cherry-pick --abort
```

The clean path keeps the source author and message, records the caller's committer, and creates a new commit with only the destination parent. Conflicts refuse without modifying working files unless every conflicting path has an explicit side choice. Staged entries must be committed or unstaged first. Dirty files on affected paths are refused; unrelated edits remain in place. No-op replay does not write a new commit. Abort can only clear a prepared intent; once applying, continue the exact operation.

The first clean replay intent upgrades that repository's SQLite schema to v13. Its explicit source commit and selected source parent are retained in the same transaction as the final ref and operation receipt; inspect them with `op show`. On process restart, source-parent choice, recomputed tree and result parent are checked before filesystem reconciliation. A missing provenance row cannot be interpreted as ordinary merge. Legacy readers refuse the schema rather than ignore active replay metadata. The regular-file Windows executor uses the same journal and exact replay checks; platform-specific write/recovery qualification is tracked in the portability gate. A conflict can be resolved in one command by repeating `--resolve PATH=ours`, `PATH=theirs`, or `PATH=base` for exactly the paths from `cherry-pick-plan`. Choices name immutable versions, not current working bytes. Partial, duplicate or unrelated choices refuse; no persistent editable draft is created. Schema v15 records the choices in the journal and completed receipt, with the exact source and parent. Continue independently recomputes the conflicting plan and result before any recovery writes. Inspect the selected paths with `op show`. Interactive editable conflict drafts remain open. Bounded [active-branch rebase](ACTIVE_REBASE.md) uses a separate exact multi-step receipt and the same worktree executor.
