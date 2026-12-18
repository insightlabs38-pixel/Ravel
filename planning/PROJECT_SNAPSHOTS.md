# Project Snapshot publication

An existing Snapshot pins a manifest version and an ordered set of exact component commits. Current repository branches are not read to refresh unchanged components. Pass explicit `--pin COMPONENT=REVISION` to advance a selected component. Portable effective content is derived separately from mount locations, roles, dependencies, configuration references, and immutable trees, not local paths or publication history.

`ravel project snapshot prepare` saves a UUID and exact prior ref/manifest/pins. `snapshot resume UUID` verifies and durably retains each repository commit before a Project SQLite transaction inserts the immutable Snapshot and updates its ref. `snapshot create` performs both steps. `snapshot pending` exposes retryable operations. A missing or mismatched local binding never substitutes another repository or a newer head. Rebinding the exact repository and resuming keeps the original proposal.

The component retention receipts are append-only. Aborting an unpublished proposal retains any pins already written; it does not erase objects or affect repository branches. Repeating a completed operation returns its Snapshot. Actual process exits were tested before pins, after each of two independent pins, before the Project commit, and after it. The contract is recoverable across databases, not distributed ACID.
