# Project workspace views

A named Project workspace selects a published Snapshot and coordinates the current, independent working copies of its component repositories. It does not clone a repository, switch its branch, change its index, or give the Project authority over another Project's members. Multiple named views over the same machine binding observe the same physical working copy. Independent linked worktree provisioning is outside this checkpoint.

Use `project workspace create NAME --from main`, `project workspace open NAME`, and `project workspace status`. A worktree report shows each pinned commit, observed head, staged and working deltas, and missing binding diagnostics. Selecting or closing a view only edits the Project database. `repin` requires the prior exact Snapshot.

Use `project workspace materialize --into NEW_DIRECTORY` for execution inputs independent of dirty component worktrees. The system resolves the exact historical manifest and commits, verifies each repository and closure, and writes component trees at their declared mounts. A failure leaves an explicit incomplete marker; it never overwrites an existing destination. `project smartlog` links the selected component state, separate Snapshot ancestry, and Change Set receipts without merging repository histories into a synthetic one.
