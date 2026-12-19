# Sparse Project workspace export

```sh
ravel --json project workspace materialize review --into /new/export \
  --component app --component docs --include-dependencies
```

A selected workspace pins an immutable Snapshot. Repeat `--component` with exact names or UUIDs from that Snapshot. Without `--include-dependencies` only the named components are read and exported. With it, Ravel follows the exact frozen manifest's dependency graph transitively. Unselected bindings may be offline. If any selected binding or verified object is missing, preflight refuses before creating the export.

The receipt gives the full source Snapshot and source-content identity, then the exact subset of component IDs, mounts, pinned commits and exported file count. The subset is not a complete workspace, and the source-content identity is not a hash of the subset. This creates a fresh plain directory and does not change branches, read dirty component files, create a sparse live checkout, or fetch missing remote objects.
