# Typed repository history queries

Ordinary branch and tag selectors remain the default. `ravel query EXPR` combines them into a bounded repository commit set without reading or editing the working tree.

- Bare `@`, `branch:NAME`, `tag:NAME`, or a full commit ID select one immutable commit.
- `ancestors(X)` includes the selected commits and their ancestry. `parents(X)` selects only direct parents.
- `union(A,B)`, `intersect(A,B)`, and `minus(A,B)` combine sets.
- `range(A,B)` selects ancestors of B that are not ancestors of A.
- `bases(A,B)` requires two singleton sets and returns every maximal common ancestor, including multiple bases in a criss-cross graph.
- `touches("path with spaces",X)` keeps members whose exact tracked entry changes from the first parent. For a root commit it compares against absence. A directory entry changes when its immutable tree changes.

Try `ravel query 'touches("src/path.rs",range(tag:v1,branch:main))' --limit 25`. JSON includes the exact set cardinality before the display limit. Rows sort by committer timestamp descending, then full ID; this presentation order is not an ancestry assertion. All anchors are resolved together in one repository read transaction. Excessive expressions or graph work fail rather than silently truncating answers. The language does not evaluate shell code or mix Project and repository DAGs.
