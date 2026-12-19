# Typed repository history queries

Ordinary branch and tag selectors remain the default. `ravel query EXPR` combines them into a bounded repository commit set without reading or editing the working tree.

- Bare `@`, `branch:NAME`, `tag:NAME`, or a full commit ID select one immutable commit.
- `ancestors(X)` includes the selected commits and their ancestry. `parents(X)` selects only direct parents.
- `union(A,B)`, `intersect(A,B)`, and `minus(A,B)` combine sets.
- `range(A,B)` selects ancestors of B that are not ancestors of A.
- `bases(A,B)` requires two singleton sets and returns every maximal common ancestor, including multiple bases in a criss-cross graph.
- `touches("path with spaces",X)` keeps members whose exact tracked entry changes from the first parent. For a root commit it compares against absence. A directory entry changes when its immutable tree changes.

Try `ravel query 'touches("src/path.rs",range(tag:v1,branch:main))' --limit 25`. JSON includes the exact set cardinality before the display limit. Rows sort by committer timestamp descending, then full ID; this presentation order is not an ancestry assertion. All anchors are resolved together in one repository read transaction. Excessive expressions or graph work fail rather than silently truncating answers. The language does not evaluate shell code or mix Project and repository DAGs.

Path-filtered `ravel log` can reuse the verified first unseen parent Commit already loaded to compare the path. It holds at most one such Commit and keeps both parent modes, output order and graph limits. Eight alternating optimized warm-metadata pairs over 2,048 commits returned the same 17 changes in every pass; path-filtered median was 25.97 → 18.17 ms. The unfiltered control was 15.14 → 14.70 ms (mixed individual rounds). These timings are for local history traversal, not cold reads or the whole CLI. Reproduce with `cargo test --release --locked --lib graph::prefetch_tests -- --include-ignored --nocapture`; raw rows are in `HISTORY_PREFETCH_RESULTS.csv`.
