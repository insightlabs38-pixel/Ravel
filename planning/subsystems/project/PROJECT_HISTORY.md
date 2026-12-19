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

Two warm ext4 trials (16 alternating pairs each) measured the tree-projection stage of a 32,768-file tree. One changed 512-file group: 22.80→0.40 ms (16/16); 32 changed groups: 23.23→10.34 ms (15/16). All-groups-changed control: 23.80→23.72 ms. A 128-file control was 168→153 µs with mixed pair results. The same exact changed-file maps were checked in every pair; this is neither a full CLI latency claim nor a new storage format. Raw rows: `../../research/project/PROJECT_TREE_PROJECTION_RESULTS.csv`. Reproduce with `RAVEL_TREE_REVIEW_BENCH_DIR=SCRATCH cargo test --release --locked --lib differential_tree_projection_comparison -- --ignored --nocapture`.

## Attribute lines to published Snapshots

`ravel project snapshot blame COMPOSED_PATH --from SNAPSHOT` traces the line's origin in the Project's published first-parent history. Its origin IDs are **Project Snapshots**, not the underlying repository Commits. It uses the exact historical manifest to resolve each mount and verifies its pinned native tree. Identical bytes can inherit their line origin across a move to a separately stored component only if the other pool's exact Blob verifies. Native branch tips and working files do not enter this comparison.

This is a literal composed-path query, with the same bounded line-alignment and explicit unresolved behavior as native blame plus a Snapshot pin budget. It does not infer a mount rename. A missing historical component or Blob can leave unproved origins unresolved; corrupted bytes are refused. Two integration fixtures check different repository pools, an unavailable historical binding, rejected corruption, and a moved mount where the same native pin exposes a different relative file.

## Combine published Snapshot sets

`ravel project snapshot query 'touches("app/src/main.rs",range(ref:stable,ref:review))'`
returns exact published Snapshots on review ancestry but outside stable's
ancestry, filtered to those that changed the composed path. Use a Project
ref (bare or `ref:NAME`) or a full Snapshot ID. `ancestors` includes its
anchors; `parents` returns direct parents only; `union`, `intersect` and
`minus` perform set operations.

`content(SET)` selects changes to effective source. `component(NAME_OR_UUID,SET)`
selects exact pin or mount changes; `pinned(NAME_OR_UUID,COMMIT_ID,SET)` tests
an exact component pin without opening its working directory. A name refers
to each Snapshot's historical manifest. `touches(PATH,SET)` compares the
path against the first parent (or absence at a root), opening needed exact
historical bindings. A missing needed binding is not a deletion, and one
physical binding's cached proof cannot stand in for another.

All refs resolve in one read transaction. JSON returns total exact
cardinality and a separately limited list sorted by full Snapshot ID.
That stable ordering does not assert chronology. Each row includes the ID,
parent, effective content ID and manifest ID. Expression, graph, pins and
path work are bounded; a limit error never produces a partial set. Pending
proposals, native commit graphs and Change relationships are separate.
