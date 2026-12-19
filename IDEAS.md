# Ideas pending evidence

Keep storage representation research separate from logical identity. Compare immutable packs against the loose baseline on actual and holdout histories after canonical objects exist.

- Pack catalog: qualify append-only generation discovery, exact expected ID sets, old-file handle retention, and process cuts before letting refs depend on packs. Investigate compact per-pack fan-out for point lookups and codec selection on the SQLite/Go/ZIP/random holdouts. A small-object allocation win alone is not evidence for moving large Blob reads or deleting loose data.
