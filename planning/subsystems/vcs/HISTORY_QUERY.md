# Typed repository history queries

Ordinary branch and tag selectors remain the default. `ravel query EXPR` combines them into a bounded repository commit set without reading or editing the working tree.

- Bare `@`, `branch:NAME`, `tag:NAME`, or a full commit ID select one immutable commit.
- `ancestors(X)` includes the selected commits and their ancestry. `parents(X)` selects only direct parents.
- `union(A,B)`, `intersect(A,B)`, and `minus(A,B)` combine sets.
- `range(A,B)` selects ancestors of B that are not ancestors of A.
- `bases(A,B)` requires two singleton sets and returns every maximal common ancestor, including multiple bases in a criss-cross graph.
- `touches("path with spaces",X)` keeps members whose exact tracked entry changes from the first parent. For a root commit it compares against absence. A directory entry changes when its immutable tree changes.

Try `ravel query 'touches("src/path.rs",range(tag:v1,branch:main))' --limit 25`. JSON includes the exact set cardinality before the display limit. Rows sort by committer timestamp descending, then full ID; this presentation order is not an ancestry assertion. All anchors are resolved together in one repository read transaction. Excessive expressions or graph work fail rather than silently truncating answers. The language does not evaluate shell code or mix Project and repository DAGs.

Path-filtered `ravel log` can reuse the verified first unseen parent Commit already loaded to compare the path. It holds at most one such Commit and keeps both parent modes, output order and graph limits. Eight alternating optimized warm-metadata pairs over 2,048 commits returned the same 17 changes in every pass; path-filtered median was 25.97 → 18.17 ms. The unfiltered control was 15.14 → 14.70 ms (mixed individual rounds). These timings are for local history traversal, not cold reads or the whole CLI. Reproduce with `cargo test --release --locked --lib graph::prefetch_tests -- --include-ignored --nocapture`; raw rows are in `../../research/vcs/HISTORY_PREFETCH_RESULTS.csv`.

## Managed Change anchors

`change(NAME_OR_UUID)` selects the current proposed Commit of one managed
Change; `change_base(NAME_OR_UUID)` selects its exact immutable base.
`change_revision(REVISION_ID)` selects the proposed Commit behind one exact
historical **Change Revision**, not a Commit ID. A stable Change UUID survives
rename; a prior immutable revision remains explicitly selectable. Missing or
wrong-kind IDs fail rather than falling back to a branch.

For example, `ravel query 'touches(src/lib.rs,range(change_base(parser),change(parser)))'`
finds changes to the tracked path in that proposal's native Commit ancestry,
independently of the active worktree and unrelated branch commits. All anchors
share the same read transaction; the reported set is still a repository
Commit set, not a Change successor graph or a Project Snapshot set.

## Line provenance

`ravel blame PATH [--from EXACT_REVISION] [--limit COMMITS]` reports each line's originating Commit and line number along the selected first-parent history of that literal path. It ignores the active worktree. The command does not infer renames, follow a merge's other parents, or attribute a line through a deletion/recreation. JSON preserves exact UTF-8 line bytes; the human view visibly escapes terminal control characters.

The command is bounded (512 examined commits by default, up to 4,096, plus text and alignment limits). A binary/oversized target refuses. If history runs out or an older text alignment cannot be established, already proved origins remain and unproved lines are marked unresolved with the reason. It never fills in a boundary commit as a guessed origin.

The separate `python3 scripts/blame-holdout.py BINARY` fixture built a 12-commit Git history and imported it through the ordinary adapter. All 6,000 mapped first-parent line origins, line numbers, and final line bytes matched independent Git output. Native tests also cover a merge, recreation, dirty working files, sparse and dense changes, and truncated history. This is deterministic first-parent scope, not a claim of parity with every Git blame heuristic.

Pass `--follow-renames` to carry a line's history across **unique exact** renames. It looks only for a single removed file and single added file with the same complete Blob identity and mode, within a fixed tree-scan and rename budget. Approximate moves, moves edited in the same commit, and a copy with no removed source are not inferred. If an otherwise exact match has multiple source or destination candidates, the affected lines stay unresolved rather than choosing arbitrarily. In JSON, each followed origin's `path_index` names an entry in `origin_paths`; without this option the literal-path output remains unchanged.

The independent [managed query receipt](../../research/vcs/MANAGED_HISTORY_QUERY.json)
uses 291 real Git-derived commits and two scoped native captures. Both
branch and dirty working bytes stayed unchanged. Run
`python3 scripts/managed-history-query-holdout.py RAVEL RIPGREP_BARE SCRATCH`
with the pinned `compat-holdout` fixture.

## Resumable first-parent path history

`ravel --json log --path src/lib.rs --scan-budget 100 --limit 20` returns
at most 20 matching rows while examining at most 100 first-parent
Commits. Reuse `page.next_anchor` as `--from FULL_ID` with the same path
to continue. An empty page can still have a continuation; a null
continuation means the root was reached. The immutable anchor does not
follow later changes to a branch. Omitting `--scan-budget` leaves ordinary
log output and all-parent options unchanged.

The [Ravel and QOI checks](../../research/vcs/HISTORY_FIRST_PARENT_PAGES.jsonl)
reconstructed the same rows as unpaged native history and independent
[Git first-parent log](https://git-scm.com/docs/git-log). The sparse Ravel
path included 17 empty pages. Reproduce with
`scripts/history-page-holdout.py RAVEL GIT_REPO REVISION PATH SCRATCH`.

On the full imported QEMU v2.10.0 branch, 41 pages examined all 20,945
first-parent Commits for `VERSION`. They returned the same 169 matches
in the same order as independent Git, including continuation across 16
empty pages. [Exact receipt](../../research/vcs/HISTORY_QEMU_FIRST_PARENT.json).
