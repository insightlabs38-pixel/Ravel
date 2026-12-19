# Ideas pending evidence

Keep storage representation research separate from logical identity. Compare immutable packs against the loose baseline on actual and holdout histories after canonical objects exist.

- Pack catalog: qualify append-only generation discovery, exact expected ID sets, old-file handle retention, and process cuts before letting refs depend on packs. Investigate compact per-pack fan-out for point lookups and codec selection on the SQLite/Go/ZIP/random holdouts. A small-object allocation win alone is not evidence for moving large Blob reads or deleting loose data.

## Deferred engineering decisions

- **Tree enumeration locality.** Decoded-tree caching within one merge correctly preserved independent mount depth and path checks. First-touch admission helped shared histories (36.1 to 28.3 ms) but retained 4.19 MB on the disjoint control and won only one of eight disjoint comparisons. Two-touch admission avoided retained decoded rows on disjoint input but still did not establish a non-regression. No default was enabled. Revisit with a cheap verified structural-overlap gate and real multi-repository ancestry traces.
- **Live packed-object catalog.** Explicit targeted repair is verified without any object eviction or fallback on corruption. A live catalog still needs durable authority and old-reader fencing before advertising packed-only refs or retiring loose copies. Compute safe roots across all members and retained work first.
- **Git SHA-256 bridge.** The pinned top-level Gitoxide release exposes the supported SHA-1 path; do not infer complete SHA-256 interoperability from a low-level digest feature. A future bridge needs qualified object/ref mapping, explicit format selection, occupied-destination behavior, and external Git parity for packed histories.
- **Project remote increments.** The exact offline delta is independent of S3. Provider-side incremental upload needs conditional manifests, complete availability before ref publication, and restart/rollback receipt tests before replacing the full v1 archive protocol.
