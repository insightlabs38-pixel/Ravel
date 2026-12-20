# Typed Project Snapshot history

`ravel project snapshot history [TARGET] [--since ANCESTOR] [--limit N]` walks one published Snapshot ancestry, newest first. The ancestor boundary is exclusive; an unrelated boundary is refused. JSON includes total matching rows before display limits.

- `--content` reports changes to effective Project content rather than every new history identity.
- `--component NAME_OR_UUID` reports changes to that component's mount or exact pinned commit. Add `--content` to compare mount and tree rather than commit history.
- `--path COMPOSED/PATH` compares immutable types and object identities in each historical Project composition, including a component mounted at that path or descendant mounts inside the requested directory. Missing historical source needed to resolve a leaf is an error, not an assumed deletion. This does not read dirty working files.

This is typed Project Snapshot history, separate from the repository commit-set language and the logical Change DAG.

With explicit `--since`, verify the recorded first-parent chain through
the exact ancestor, including the ancestor itself, and stop there. Earlier
rows are outside the requested comparison; use unbounded history or
Project doctor to inspect them. Missing or damaged rows inside the interval,
an invalid baseline, and an unrelated ref still refuse. This changes
neither export nor deep verification, and the same work budgets apply.

Ten matched optimized CLI pairs over 320 published Snapshots pinned to
real ripgrep history produced identical complete JSON. The last four
changes took **8.32→4.06 ms** median wall; a 12-Snapshot literal path query
**8.23→5.07 ms**, and a 192-Snapshot component interval **7.68→6.01 ms**.
The 319-Snapshot control was flat. An independent warm SQLite fixture
with 768 Snapshots and a four-row proof was **13.11→0.14 ms** (selection
only, not total CLI). The corruption test proves that standalone history
without a baseline still refuses a malformed earlier row and that any
affected row in the explicitly requested interval is also refused.

[CLI rows](../../research/project/PROJECT_HISTORY_INTERVAL_CLI.csv)
and [native selection rows](../../research/project/PROJECT_HISTORY_INTERVAL_NATIVE.csv).
Reproduce with `python3 scripts/project-history-interval-holdout.py OLD NEW RIPGREP_BARE SCRATCH`
using the Git pin checked by the script.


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

### Managed Change Set endpoints

`change_set_base(NAME_OR_UUID)` selects the immutable published base of a
verified local Change Set selection. `change_set_result(NAME_OR_UUID)`
selects its exact published Snapshot; draft, prepared and aborted sets
cannot supply a result. For example:

```text
ravel --json project snapshot query 'range(change_set_base(batch),change_set_result(batch))'
```

Both endpoints are observed in the same read transaction as any other query
selector. Result checks bind the published operation, parent, manifest,
selected new commits, and every unselected pin. A later ref move cannot
change these endpoints. These are Project history sets, not repository
Change graphs. Metadata-only operations need no owner checkout and do not
assert that code was built, attested or deployed.

The [independent real-history receipt](../../research/project/MANAGED_CHANGE_SET_QUERY.json)
used 355 Git-derived ancestors, selected two independent component
changes, and repeated the exact result after the main Project ref moved
and both owning repositories were offline. The native fixture separately
refuses a valid but unrelated Snapshot substituted for the real
publication receipt. Run scripts/project-change-set-query-holdout.py
RAVEL GIT OPAQUE_FILE SCRATCH GIT_PIN.

### Reuse prepared catalog statements, not observed results

The native catalog reader reuses three prepared SQLite statements for
schema observation, Snapshot headers and pin rows on the same connection.
It still reads and validates every selected row. A test changed a pin and
the schema version on the same connection and checked the new observations,
including refusal of a damaged pin.

On the 320-Snapshot ripgrep history, ten alternating optimized ext4
pairs took an exact full history query from **7.21→5.58 ms** (9 of 10
wins) and a 192-Snapshot component interval from **5.83→4.60 ms**
(10 of 10). The short interval improved less; the path-query cohort
was mixed despite lower median. Whole-Project doctor was broadly
unchanged at sparse and dense histories, both shallow and deep.
Every reported row and doctor receipt matched. This is a history-query
improvement, not faster complete storage verification.

[History pairs](../../research/project/PROJECT_CATALOG_HISTORY_PAIRS.csv)
and [doctor controls](../../research/project/PROJECT_CATALOG_DOCTOR_PAIRS.csv).
Repeat using the existing `project-history-interval-holdout.py` and
`project-pin-verification-holdout.py` drivers. Exact base `3d77288` binary:
`60b5ad321b60e975f5ae53764790da218f0ddcd0c25b3df8d79bf88698b03b6d`;
trial `f6c8ff590f63ea8ef40a22f3ffcee27f94e024d89698a15512d5d23cb3cb8d36`.

### Walk large first-parent histories in pages

`project snapshot history-page [REF_OR_ID] [--path PATH | --component
NAME] [--content] [--limit 50] [--scan 512]` checks only a bounded
window of exact Snapshot ancestry. Use each non-null `next_anchor` as the
next positional argument, repeating the filter. The next anchor is a
retained immutable Snapshot ID, never an offset into a moving branch.
An empty filtered page can still have a continuation. This mode does not
claim a total count or scan the complete ancestry upfront.

A 4,203-Snapshot fixture crossed the former 4,096-Snapshot full-query cap,
reconstructing every ordered result after the branch moved. A separate
two-component fixture verified identical path-change rows across a
component removal, including an empty filtered intermediate page.

### Follow an exact Snapshot forward into local deployment

`project snapshot evidence REF_OR_ID [--retained]` shows recorded local
Runs, task-output IDs, and the releases made from that exact Snapshot.
It separates full, replayed or projected execution evidence from
deployment intent and the last recorded serving generation. A newer
failed Snapshot can therefore show its failed Run with no rollout
while the prior Snapshot still shows its healthy serving generation.

This command does not read artifact bodies or contact an endpoint.
A recorded serving pointer is not a liveness check or a new attestation.
The history option includes inactive retained generations and expressly
reports an incomplete bounded search.

A deep Project history can also be moved, not just queried in pages.
Archive and ordinary history traversal no longer reject a chain solely
at 4,096 Snapshots. The canonical header still has its 16 MiB bound,
with early admission based on the minimum bytes represented by its
records and the existing pin budget. A 4,203-Snapshot compact named-ref
archive restored both end identities and verified the retained history
with its original source unavailable. Older builds can still refuse
archives past their original count limit.

Use repeated `--include-ref NAME` on `project bundle-refs` or
`project bundle-delta-live` to archive exact selected names. Include
the primary explicitly; no prefix or tracking-name expansion occurs.
The selection and its closure are captured in one database read.
The all-ref backup remains the default. A Project with 257 names kept the
full-backup cap but restored an exact two-ref compact archive and a
later increment independently, without including its other names.

### Trace an included change from components to published Snapshots and rollouts

`contains_commit(COMPONENT,NATIVE_COMMIT_ID,SET)` selects a published Snapshot
when its exact component pin includes that native Commit along any verified
parent route. It includes the pinned Commit itself and ancestry through a second
merge parent. It does not infer equivalent cherry-picks. An exact `pinned` query remains
metadata-only; ancestry needs the matching local native owner and refuses
missing required graph data instead of assuming a negative.

```sh
ravel project snapshot query 'contains_commit(app,NATIVE_COMMIT_ID,ancestors(main))'
ravel project snapshot history-page main --component app --contains-commit NATIVE_COMMIT_ID
ravel project rollout trace-pin --repository REPO_UUID --commit NATIVE_COMMIT_ID --contains --retained
```

The page can resume from its exact next Snapshot even after a ref moves.
The rollout command reports recorded generation and Run IDs, not live probes
or publication authority. Without `--contains`, it still matches only the
exact pin and works with the original native repositories gone.

The [real QOI holdout](../../research/project/CONTAINS_NATIVE_COMMIT_QOI.json)
matched Git across 64 published Snapshots: 17 contained a chosen merge
second-parent Commit and 47 did not. A separate native fixture paged through
all 4,203 Snapshots and included a real native ancestor rather than only the
pinned tip. The release fixture found a later recorded rollout containing
the earlier Commit, while exact-pin lookup continued to find only the
earlier retained generation.

`project change-set exposure REPOSITORY_UUID --contains COMMIT` pages pending
Change Sets by exact native ancestry. Drafts include unchanged pins inherited
from their base as well as selected revisions; prepared Sets use the exact
Snapshot intent. Optional `--fix COMMIT` reports whether each matching pin
contains the named fix, not whether the behavior is repaired. The Project and
its published refs, proposals and runtime are unchanged.
