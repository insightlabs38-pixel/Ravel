# Ravel execution state

## Resume from the exact remote `develop` head

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. One source
writer; leave `main`, earlier CI runs and ZeroS3 alone. Releases, tags and
submission require the owner's decision. H12 supplements v2.2: finish the
original implementation and advanced research before X1–X6. User-facing
README, install/command guides and demo belong to the release phase. H33
prioritizes integrated Project, storage, migration, CI and rollout workflows
over isolated optimizations. Keep `main` stable for the owner’s video merge.

## Current checkpoint

- **Self-hosted fixture:** an exact Ravel revision built through native
  two-component Project CI, passing its own selected tests. The second Run
  replayed only the 44 MB build artifact and freshly ran companion
  verification; the independent Project backup restored with the sender
  offline. [Reproducer and receipt](qualification/SELF_HOSTING.md).
- **Controlled reviews:** causal pin combinations have their own non-full
  Run ledger. Private preview serves a prepared Change Set without moving
  refs; artifact lineage joins that output content back through recorded
  source, reuse and rollout history.
- **Followed rollout and exact provenance:** one foreground process runs
  Project CI and serves the configured static or explicitly trusted OCI
  rollout. The local static rehearsal kept the prior deployment after a
  failed Run. Trace records exact source pins, Run, attempt and artifact;
  hosted Docker is a separate qualification.
- **Artifact exchange:** explicit, content-only S3 backup and fresh
  restoration. A real compatible endpoint restored the same 9 MiB body
  under two paths, plus an empty output, with the sender and Run store
  offline. Artifact recovery does not import provenance or change refs.
- **CI replay storage:** fully cached Runs retain no disposable captured
  source. Actual Ravel tree and ELF captures saved 3.5 MB and 14.8 MB per
  replay respectively; task/artifact receipts and protected Run rules
  remain unchanged. [Paired evidence](research/ci/ISOLATED_REPLAY.md).
- **Guarded local Git bridge:** planned and completed a seven-Commit
  ripgrep fast-forward in both directions. Outbound wrote only 68 absent
  objects from an exact 14,262-object closure; native cut tested the
  unchanged old ref before retry. [Proof](research/vcs/GIT_BRIDGE_ROUNDTRIP.json).
- **Retained shared-pool recovery:** independently recover 6,236 exact
  objects with a separate packed or ordinary checkpoint. Refuse stale
  member rebinds and leave the prior generation intact.
  [Workflow and limits](subsystems/storage/SHARED_POOL.md#retained-pool-checkpoint-and-offline-recovery).
- **Metered S3 mode:** exact local metadata witnesses reduced provider GETs
  from 3,258 to 58 on two actual histories; verified local contents did not
  change. [Transport receipt](research/exchange/PROJECT_METADATA_REUSE.json).

- **Project filesystem and S3 receive:** exact pinned fetch into private tracking,
  offline review and local protected reconciliation. Two independent
  repositories, a missing required body, an actual process exit, stale
  expectations, and preservation of staged and dirty content were checked.
  A real ZeroS3 endpoint returned just 24 new Blob bytes against a retained
  65 MiB file. The offline CLI dogfood refused publication until a fresh
  local protected CI run attested the exact proposal. Two successive
  three-way updates retained an independent local library Commit, then an
  overlapping library edit produced a conflict and no local proposal.
  [Commands and scope](subsystems/exchange/PROJECT_EXCHANGE.md#fetch-and-reconcile-an-existing-project).

- **Portable draft review:** review exact Change Set diffs offline, reuse
  sections from a prior capsule, or materialize a plain proposed tree.
  None of these operations imports editable drafts or moves refs.
  [Exact real fixture](subsystems/exchange/PROJECT_EXCHANGE.md#review-a-draft-offline).
- **Release anchors:** inspect one native tag or page by exact name; create
  a branch from `tag:NAME` or `commit:FULL_ID` without switching. The
  [263-Commit workflow](subsystems/vcs/TAG_INVENTORY.md) passed deep verification.
- **Qualified private Linux build: `f5bd4da`.** 539 passed, zero failed,
  67 dedicated ignores, plus protected CLI dogfood. The installed package
  fetched the five-Commit Git-history suffixes for Ravel and ripgrep
  with 821,632 copied bytes against a 52,563,189-byte initial bank.
  631 selected file contents and modes matched independent Git offline.
- **Signed Git migration:** same-format opt-in restoration preserves
  object IDs and opaque signature headers. Independent Git verified real SSH
  signatures on both formats. A full 2,381-Commit ripgrep branch preserved
  982 signed commits and passed Git fsck after offline reverse export.
  [Exact scope](subsystems/exchange/GIT_EXCHANGE.md#opt-in-lossless-signed-commit-migration).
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

- Qualify the combined exact implementation after rollout, artifact
  recovery, and CI replay milestones. Rehearse the two-repository protected
  reconciliation through one verified local route; record exact provider
  coverage rather than inferring it from local mocks.
- Keep the default Git translation strict. The migration census reports
  bounded metadata observations and does not strip unsupported metadata.
- Continue original exchange, storage lifecycle, and platform gaps before
  any X stretch. No live reclamation, implicit remote faulting, in-place
  Windows topology, or unqualified native sandbox support.
- At H60 (21 Dec 06:00 UTC), assess the exact candidate, remaining defects,
  native packages and provider proofs. At H66 (12:00 UTC), target clean
  deliverables and concise judging docs. Stop judged work by 18:00 UTC.

Run `bash scripts/qualify-local.sh --full`; use
`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full` for a private
exact candidate. See the [qualification map](qualification/QUALIFICATION_MAP.md),
[engineering index](README.md) and [deferred ideas](backlog/IDEAS.md).
[Prior checkpoint with historical evidence](https://github.com/insightlabs38-pixel/Ravel/blob/caa50e38401215503fd645e275d42e70aec7ae87c9eadbf2ba5805d61e00cfe3/planning/EXECUTION_STATE.md).
