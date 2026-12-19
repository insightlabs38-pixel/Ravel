# Typed Project Snapshot history

`ravel project snapshot history [TARGET] [--since ANCESTOR] [--limit N]` walks one published Snapshot ancestry, newest first. The ancestor boundary is exclusive; an unrelated boundary is refused. JSON includes total matching rows before display limits.

- `--content` reports changes to effective Project content rather than every new history identity.
- `--component NAME_OR_UUID` reports changes to that component's mount or exact pinned commit. Add `--content` to compare mount and tree rather than commit history.
- `--path COMPOSED/PATH` compares immutable types and object identities in each historical Project composition, including a component mounted at that path or descendant mounts inside the requested directory. Missing historical source needed to resolve a leaf is an error, not an assumed deletion. This does not read dirty working files.

This is typed Project Snapshot history, separate from the repository commit-set language and the logical Change DAG.

## Compare composed file content

Run `ravel project snapshot diff OLD NEW --patch` to review exact composed paths across the two published Snapshots. Without `--patch` it reports the usual bounded file statistics. The two ref selectors, their immutable manifests and local bindings are captured together. The output names both exact Snapshot, manifest and effective-content IDs, so a metadata or history-only change need not appear as a file edit.

The review uses historical mount paths, not current aliases, repository branch tips or working files. An unchanged mount need not be opened. A uniquely paired addition and deletion can appear as a rename across independent repositories only when the exact Blob and mode match and both sources verify. Duplicate candidate names remain additions/deletions instead of guessing. The command bounds traversed tree entries and response size, does not write any files or pins, and is not a replacement for deep Project verification.

For a changed mount with the same pinned repository on both sides, the file review can project both trees together. It first requires evidence of a shared child directory, then avoids opening identical subtrees. Dense or flat inputs use the existing full path traversal with their already-decoded roots. This optimization changes no rename, corruption, or text policy for files in the comparison. It does not imply deep verification of omitted bytes.

Two warm ext4 trials (16 alternating pairs each) measured the tree-projection stage of a 32,768-file tree. One changed 512-file group: 22.80→0.40 ms (16/16); 32 changed groups: 23.23→10.34 ms (15/16). All-groups-changed control: 23.80→23.72 ms. A 128-file control was 168→153 µs with mixed pair results. The same exact changed-file maps were checked in every pair; this is neither a full CLI latency claim nor a new storage format. Raw rows: `PROJECT_TREE_PROJECTION_RESULTS.csv`. Reproduce with `RAVEL_TREE_REVIEW_BENCH_DIR=SCRATCH cargo test --release --locked --lib differential_tree_projection_comparison -- --ignored --nocapture`.
