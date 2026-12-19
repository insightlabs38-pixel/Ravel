# Project workspace views

A named Project workspace selects a published Snapshot and coordinates the current, independent working copies of its component repositories. It does not clone a repository, switch its branch, change its index, or give the Project authority over another Project's members. Multiple named views over the same machine binding observe the same physical working copy. Independent linked worktree provisioning is outside this checkpoint.

Use `project workspace create NAME --from main`, `project workspace open NAME`, and `project workspace status`. A worktree report shows each pinned commit, observed head, staged and working deltas, and missing binding diagnostics. Selecting or closing a view only edits the Project database. `repin` requires the prior exact Snapshot.

Use `project workspace materialize --into NEW_DIRECTORY` for execution inputs independent of dirty component worktrees. The system resolves the exact historical manifest and commits, verifies each repository and closure, and writes component trees at their declared mounts. A failure leaves an explicit incomplete marker; it never overwrites an existing destination. `project smartlog` links the selected component state, separate Snapshot ancestry, and Change Set receipts without merging repository histories into a synthetic one.

## Independently writable Project workspaces

On Linux and macOS, `ravel project workspace provision NAME --from SNAPSHOT --into NEW_DIRECTORY` builds independent native checkouts under the component names. The logical Project mounts stay unchanged; the provisioned locations are returned explicitly and shown by `workspace status NAME`. Each checkout begins at the exact published pin, preserves its repository identity, gets a fresh native pool and local refs, and can be worked in with ordinary Ravel commands. Read-only materialization and the original lightweight workspace views remain available. Writable checkout provisioning currently requires platforms with an exclusive same-filesystem directory rename.

The owner Project reserves the name and destination before copying, prepares and verifies every component in private staging, then exposes the whole directory without replacing any existing target. A durable ownership marker lets `project workspace resume-provision NAME` reuse complete components or register the already-exposed root after a process exit. It checks both repository and pool identity and preserves local edits during registration. Unrecognized targets are never adopted. Closing the named workspace unregisters it without deleting its checkout; repinning a writable workspace in place is refused.

Independent app/library tests commit and dirty one provisioned checkout while the other and both authoritative originals stay unchanged. Actual subprocess exits after one component and after root publication recover without recopying the completed component or overwriting an edit. A competing destination retains its own files. These local edits do not implicitly publish a Project Snapshot or move any authoritative native ref.

### Propose committed workspace changes

`ravel project workspace propose NAME --expect BASE [--ref main]` pins the exact committed active heads of the independent component checkouts. The selected Project ref and manifest must still match the workspace's exact published base. Changed component heads must extend their base commits. Ravel copies and verifies only the needed native objects into their owning repositories; it does not move their ordinary refs or commit working files. Staged and dirty checkout bytes are excluded.

The resulting Snapshot intent records its source workspace and remains only prepared. It can be reviewed and tested through the ordinary proposal pipeline, and a required CI policy still controls publication. Closing the workspace cannot erase the captured source receipt or its prepared pins. Tests cover two independent committed component changes with later dirty/staged edits, manifest changes, unchanged owner refs, reopening the exact intent after closing the workspace, and a real protected CLI refusal in the integrated workflow.
