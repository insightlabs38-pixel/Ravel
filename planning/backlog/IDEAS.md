# Ideas pending evidence

Keep storage representation research separate from logical identity. Compare immutable packs against the loose baseline on actual and holdout histories after canonical objects exist.

- Packed reads: test a bounded positive locator for multi-object scans against point lookup, cold-open and large/disjoint controls. Any cache must read through on misses so new publications become visible and preserve verification and first-owner selection. Compare per-pack fan-out and codecs on real source, executable, SQLite, archive and random holdouts.

## Deferred engineering decisions

- **Tree enumeration locality.** Decoded-tree caching within one merge correctly preserved independent mount depth and path checks. First-touch admission helped shared histories (36.1 to 28.3 ms) but retained 4.19 MB on the disjoint control and won only one of eight disjoint comparisons. Two-touch admission avoided retained decoded rows on disjoint input but still did not establish a non-regression. No default was enabled. Revisit with a cheap verified structural-overlap gate and real multi-repository ancestry traces.
- **Live packed-object catalog.** The additive live catalog now survives publication cuts and old readers see newly attached packs. The advisory packed census now checks committed mappings and distinct observed roots. Per-member verified rebind after an offline same-UUID move is supported; online pool moves are not. Globally frozen root accounting and old-version fencing still precede packed-only production refs, loose retirement or compaction. The ext4 physical win does not justify those operations by itself.
- **Git SHA-256 bridge.** The pinned top-level Gitoxide release exposes the supported SHA-1 path; do not infer complete SHA-256 interoperability from a low-level digest feature. A future bridge needs qualified object/ref mapping, explicit format selection, occupied-destination behavior, and external Git parity for packed histories.
- **Project remote increments.** The S3 native bank now supports incremental object transfer with prior-version witnesses and complete restore. Next qualify streamed or multipart large individual objects, batched provider witness discovery on very wide inventories, and restartable verified download staging; do not conflate offline archive increments with live ref publication.
