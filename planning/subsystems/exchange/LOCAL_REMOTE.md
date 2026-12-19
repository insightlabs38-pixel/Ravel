# Filesystem repository exchange

The local remote is a native filesystem directory, not a server. Its permissions define who may publish. Format and ownership of ordinary native repositories, standalone bundles, and the S3 adapter are unchanged.

- `ravel remote init PATH` creates the remote. `remote push PATH --from REV --branch NAME` creates a ref; add `--expect EXACT_ID` for a verified fast-forward. A competing change cannot be overwritten.
- `remote fetch PATH --branch NAME --into TRACKING [--base EXACT_ID]` verifies the selected closure and installs a new inactive branch without editing working files. A supplied base must be a strict ancestor, valid in the receiver, and consistent with the source inventory.
- `remote clone PATH --branch NAME --into NEW_DIRECTORY` materializes a fresh verified repository with its own identity. The private clone pool groups directory barriers before publishing its internal ref; every payload is still individually checked and flushed. Unix `remote pull PATH` keeps the existing guarded fast-forward/worktree recovery path. Pull does not overwrite local edits.

Direct local exchange uses the same native object types, exact payload identities, depth/record/byte bounds, and canonical accounting as the file bundle. It verifies transferred Blobs from one source handle into the destination's checked staging path and never relies on size or existence alone. It does not create a temporary full bundle. An interruption can retain verified immutable objects, but a ref is not advanced before the exact closure is available and the ref expectation is checked again.

Independent tests compare full/thin receipts against ordinary file bundles, corrupt both sides separately, exercise a competing publisher and process exits before push and clone publication, and prove retry from the exact verified objects. Dirty worktree refusal and exact pull are covered by the prior workflow. The optimized holdout script seeds ordinary native histories and checks every transfer's receipt plus independent native deep verification.

`python3 scripts/local-remote-holdout.py BEFORE AFTER EXT4_SCRATCH` alternates order over four fresh destinations per family (optimized binaries, repeatedly used immutable source). On the final candidate:

| Workload | Full push | Clone | Incremental push | Incremental fetch |
|---|---:|---:|---:|---:|
| 1,024 × 1 KiB | 1.78→1.59 s | 2.98→1.74 s | 67→56 ms | 54→51 ms |
| 6 × 8 MiB | 205→122 ms | 459→205 ms | 219→119 ms | 295→123 ms |

All 16 large-data pairs and all four small-file clone pairs were faster; small push/fetch timing varied. The direct-only experiment had slowed the small clone (2.79→3.03 s), which is why the final candidate also groups directory barriers in the still-unready clone. [Raw paired runs](../../research/exchange/LOCAL_REMOTE_TRANSFER_RESULTS.csv) include both variants. Every compared receipt matched and transferred histories independently passed deep verification.

## Independent Project exchange

The same filesystem remote can retain independent Project histories without mixing them with ordinary repository refs. `ravel --at PROJECT remote project-push PATH --from SNAPSHOT --branch NAME [--expect EXACT_SNAPSHOT]` publishes one exact, complete Snapshot ancestry using a durable, content-addressed Project v1 archive. `remote project-refs PATH --project UUID` lists named refs only for that Project; `remote project-clone PATH --project UUID --branch NAME --into NEW_DIRECTORY --reference IMPORTED` restores the pinned Project and its independently identified component repositories.

The catalogue compares the observed generation again after the verified archive is durable. An existing ref only accepts exact fast-forward ancestry. Multiple refs pointing at one archive share its bytes. Before restore, Ravel checks the archive digest on the same handle used for bound Project/Snapshot validation. Tests cover stale/non-descendant pushes, a competing valid winner, two component histories after original sources become unavailable, corrupt archive refusal without creating a destination, and a process exit between archive installation and ref publication. This is a full-archive filesystem path, **not** incremental Project replication or live ref synchronization into an existing Project.
