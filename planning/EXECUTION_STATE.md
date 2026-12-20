# Ravel execution state

## Resume from the exact remote `develop` head

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. One source
writer; leave `main`, earlier CI runs and ZeroS3 alone. Releases, tags and
submission require the owner's decision. H12 supplements v2.2: finish the
original implementation and advanced research before X1–X6. User-facing
README, install/command guides and demo belong to the release phase.

## Current checkpoint

- **Portable draft review:** review exact Change Set diffs offline, reuse
  sections from a prior capsule, or materialize a plain proposed tree.
  None of these operations imports editable drafts or moves refs.
  [Exact real fixture](subsystems/exchange/PROJECT_EXCHANGE.md#review-a-draft-offline).
- **Release anchors:** inspect one native tag or page by exact name; create
  a branch from `tag:NAME` or `commit:FULL_ID` without switching. The
  [263-Commit workflow](subsystems/vcs/TAG_INVENTORY.md) passed deep verification.
- **Known-good package: `3c812b6`.** Full Linux: 530 passed, zero failed,
  66 dedicated ignores. The unpacked build verified exact pinned workspace
  comparison, physical Project pools and offline draft materialization.
  [Exact digest and checked builds](qualification/LOCAL_PACKAGE.md).
- **Remote workspace:** verified local/S3 plain Project workspace export
  materializes selected exact pins with optional dependencies; the
  [native matrix](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50529054434)
  passed. Linux S3 export can reuse a staged large verified Blob without
  sharing output inodes: [real RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50529816184)
  proved 8,388,625 fewer fetched bytes in a two-mount repeat.
  [Exchange scope](subsystems/exchange/SPARSE_PROJECT_EXPORT.md).
- **Backup chain recovery:** base, incremental and final-head failures now
  identify their stage while preserving the underlying error. The four-part
  CLI fixture verified late/early failures remove private scratch and leave
  inputs untouched. [Exact receipts](research/exchange/ARCHIVE_CHAIN_DIAGNOSTICS.json).
- **Platform limits:** Windows regular-file transitions are qualified;
  structural switches offer a fresh verified materialization without changing
  the workspace. No in-place Windows topology or new Linux restricted runner
  is enabled. Live packs are additive; scans do not authorize reclamation.

## Next

The R45 Project bisect freezes named endpoints, verifies only the exact
inclusive bracket and verifies each Run. Adjacent boundaries now also
report exact published manifest changes separately from changed native pins.
Project queries now select exact published Change Set endpoints. Continue
original storage lifecycle, portability and backup work before stretches.
Atomic CI artifact export and memory-bounded selected S3 downloads are qualified. The optional ZeroS3 path passed exact Project restore across a normal restart.
Runtime artifact usage now reports exact Run references and observed physical
footprint; it authorizes no removal. Checkout-free warm replay was held
after matched real DAG tests. Large fresh filesystem packed clones now
group native metadata and declare a new-reader floor. The exact CLI
controls, four native platforms and installed offline Project restore
passed. Initial packed-clone publication now matches exact inventory
during the full verification walk. Writable Project proof reuse was held
after the paired controls showed higher peak memory. Bound-pool
diagnostics are now available from doctor --storage and qualified in
the private package. Development startup logs are attempt-bound;
[real Compose](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50555554909/job/155994058850)
qualified fresh and replacement failures. The
private metadata-index reconstruction proved exact recovery without
changing live formats; small-record read coalescing was held. H60:
reassess candidate, real platforms/providers and defects. H66: aim for
verified clean deliverables and accurate judging docs.

Run `bash scripts/qualify-local.sh --full`; use
`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full` for a private
exact candidate. See the [qualification map](qualification/QUALIFICATION_MAP.md),
[engineering index](README.md) and [deferred ideas](backlog/IDEAS.md).
[Prior checkpoint with historical evidence](https://github.com/insightlabs38-pixel/Ravel/blob/caa50e38401215503fd645e275d42e70aec7ae87c9eadbf2ba5805d61e00cfe3/planning/EXECUTION_STATE.md).
