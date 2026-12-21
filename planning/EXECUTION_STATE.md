# Ravel execution state

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. Use the
exact remote `develop` as the checkpoint, one writer at a time. Do not
cancel previous CI, change `main`, release, film, or submit. ZeroS3 remains
paused. H12 and H33 supplement v2.2.

## What runs end to end

- Standalone native VCS and two-repository Projects keep repository and
  Change identities separate. Exact Project Snapshots connect protected
  CI, local rollouts and offline restore. [Architecture](decisions/ARCHITECTURE.md).
- Git interoperability covers local SHA-1 and SHA-256, signed and linked
  histories, and explicit donor repair, not implicit remotes. Linked
  reftable uses the authoritative HEAD, not the Git discovery stub; real
  QOI strict fsck covered 937 objects with worktree controls unchanged.
  [Scope](subsystems/exchange/GIT_EXCHANGE.md).
- Real QEMU and QOI recovery restored 328,390 objects (6.73 GB decoded)
  on RustFS, both repository pins and 13 Gitlinks. Independent Garage
  proved whole and selected packed recovery, including missing-page
  refusal. [Native exchange](subsystems/exchange/S3_REMOTE.md).
- A mixed million-object history used roughly 202 MB instead of 4.25 GB
  allocated loose. Explicit guarded mixed packs can keep a checked
  survivor subset, with independent backup and interruption recovery.
  [Packed Git receipt](research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json)
  and [guarded retirement](research/storage/GUARDED_MIXED_PACK_RAVEL_QOI.json).
- Native Windows has tested file workflows, isolated trusted-host jobs,
  offline artifact archives and independently qualified loopback RustFS,
  including 513 MiB Blobs. In-place file/directory topology and writable
  S3 resume remain unsupported on Windows. [Exact platform proof](qualification/QUALIFICATION_MAP.md).
- Release archive branch roles, loopback request admission and aggregate
  artifact budgeting are fixed. Exact historical rollout artifacts can
  recover without the source Project or Runtime; this alone confers no
  approval. [Historical output proof](research/deployment/ROLLOUT_ARTIFACT_BACKUP.json).
- Optional Linux restricted static runs were qualified on a real
  enforcing kernel for standalone work and a pinned Project. This is
  not a general sandbox or protected validation. [Policy scope](subsystems/ci/NATIVE_STATIC_POLICY.md).

## Qualification and handoff

- **Exact native archive preflight checkpoint `3ef9995`:** 795 passed,
  zero failures, 97 dedicated ignores, both targeted reftable cases and
  the unchanged 1 MiB stack. Full integrated proof included two offline
  preview routes with an exact byte range.
- **Exact resume checkpoint `7d249b4`:** 793 passed, zero failures,
  97 dedicated ignores, both targeted reftable tests, unchanged 1 MiB
  stack and integrated dogfoods. An initial observation timeout passed
  on a two-worker recheck with the same safety bound. Private static
  Linux build independently passed installed RustFS resume and portable
  recovery. [Digest and scope](qualification/LOCAL_PACKAGE.md).
- **Exact rollout checkpoint `455b21f`:** 791 passed, no failures,
  95 dedicated ignores. Both explicit reftable tests, unchanged 1 MiB
  stack and all local dogfoods passed. The exact hosted default, native
  Linux static policy, Windows trusted pipeline and OCI lanes passed.
- **S3 artifact archives `51a6171`:** real RustFS restored a 34.9 MB
  Ravel executable and an exact QOI image with the sender offline. A
  repeated identical upload sent zero new body bytes. Windows GNU
  cross-checks passed; native S3 execution is a separate hosted lane.
- **Independent private static full fallback:** exact `f5b92ec` passed 791
  combined tests with 94 dedicated ignores, no failures, 1 MiB and
  integrated dogfoods. The unpacked candidate also recovered a 34.9 MB
  exact engine with QOI offline in both Runtime scopes. Its four
  compiled options do not imply the providers are installed. The
  recorded video build remains pinned. [Package digests](qualification/LOCAL_PACKAGE.md).
- **Portable installation demo:** `python scripts/portable_demo.py RAVEL`
  uses an already installed native binary and disposable fixtures. It
  performs a branch switch, exact local clone and offline two-owner
  restore without relying on a shell task runner.
- **Built-in gate:** `bash scripts/qualify-local.sh --full` on Unix and
  `python scripts/qualify-windows.py` for supported native Windows lanes.
  Docker, native kernel confinement, and real loopback S3 are distinct.
  [Qualification map](qualification/QUALIFICATION_MAP.md).

## Still active

- S17/Q31 guarded retention and multi-owner lifecycle: explicit backed-up
  retirement and pins are real; automatic Runtime collection and generic
  online GC are not authorized by advisory census. Follow evidence rather
  than removing the guard or treating a proof shortcut as complete.
- Advanced original work has shipped scoped R39/R40, exact correlation
  and causal runs under R41/R45, and substantial R47 partial exchange.
  Do not claim every research direction or the later X1–X6 queue complete.
  [Held ideas and precise limitations](backlog/IDEAS.md).
- H60 (06:00 UTC): review exact candidate health and actual failure
  boundaries. H66 (12:00 UTC): clean judge-facing instructions, one-command
  gate and checksummed build ready for owner review. Keep the video build
  unchanged, and reserve time for owner decisions before the cutoff.
