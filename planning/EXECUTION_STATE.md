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

- **Current private Linux candidate `6fd92a0`:** 576 passed, zero failed,
  77 designated ignores across 85 targets. The unpacked full build passed
  the 1 MiB stack test, protected Project workflow and verified historical
  release recovery offline. [Hosted core](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50590412006)
  passed on this exact SHA. No public release or submission.
- **Release audit:** named-ref restore requires both archived branch
  roles, static and mixed routes share the same loopback Host guard, and
  a release checks its aggregate static serving budget before payload I/O.
- **Wide static delivery:** disk-backed generations passed restart, rollback
  and the unchanged default in-memory limit. Independently budgeted wide
  archives recovered without their sender on both isolated ZeroS3 and
  [hosted RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50595567071/job/156118711695).
  Both default admission and a budget one byte short refused the wide case.
- **Windows task ownership:** [native Job proof](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50596099941/job/156120369510)
  passed clean process-tree completion, explicit cancellation and both
  sides of the owner-exit gate. The opt-in standalone provider has its
  own native qualification and makes no sandbox claim.
- **Git migration:** approved linked worktrees and shallow donors, exact
  historical commits, and typed submodule pins. Espressif's 1,473-Commit
  branch restored with all 26 pins; an explicit QOI donor snapshot decoded
  53,843 bytes instead of its nearly 3 MB history. The earlier exact
  [Windows streaming test](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50589808392/job/156101045523)
  passed the packed 65 MiB Blob and logical executable mode.
  The signed zlib release tags and a 379-Commit QOI reftable also
  round-tripped offline.
  [Git workflows](subsystems/exchange/GIT_EXCHANGE.md).
- **Scalable exchange and recovery:** scoped S3 ref pages exceed the
  old 1,024 listing ceiling and artifacts recover only selected files.
  [RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50589581025/job/156100344269)
  recovered a 513 MiB Blob and passed both resume process cuts. Loose
  and packed archives populate independent writable checkouts on
  [native Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50589136979/job/156098943622)
  without touching the original.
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

- Continue focused scalable exchange and exact Git migration. Qualify the
  next combined checkpoint before replacing the private candidate and
  rehearse the same two-repository offline release workflow.
- Keep Git translation strict by default. Record native portability and real
  provider evidence for the exact claim, not a previous green revision.
- No live reclamation, implicit remote fetch, in-place Windows topology,
  or unqualified native sandbox support.
- At H60 (21 Dec 06:00 UTC), assess the exact candidate, remaining defects,
  native packages and provider proofs. At H66 (12:00 UTC), target clean
  deliverables and concise judging docs. Stop judged work by 18:00 UTC.

Run `bash scripts/qualify-local.sh --full`; use
`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full` for a private
exact candidate. See the [qualification map](qualification/QUALIFICATION_MAP.md),
[engineering index](README.md) and [deferred ideas](backlog/IDEAS.md).
[Prior checkpoint with historical evidence](https://github.com/insightlabs38-pixel/Ravel/blob/caa50e38401215503fd645e275d42e70aec7ae87c9eadbf2ba5805d61e00cfe3/planning/EXECUTION_STATE.md).
