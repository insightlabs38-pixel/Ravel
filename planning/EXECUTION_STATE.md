# Ravel execution state

## Resume from the exact remote `develop` head

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. One source
writer; leave `main`, earlier CI runs and ZeroS3 alone. Releases, tags and
submission require the owner's decision. H12 supplements v2.2: finish the
original implementation and advanced research before X1–X6. User-facing
README, install/command guides and demo belong to the release phase.

## Current checkpoint

- **Known-good package: `5e730c9`.** Full Linux: 501 passed, zero failed
  and 65 dedicated ignores; strict lint, 1 MiB and protected Project workflow.
  Installed RustFS standalone push and independent restore proved both layouts;
  local exact-path export and unlisted pack accounting passed independent fixtures.
  [Exact digest and earlier builds](qualification/LOCAL_PACKAGE.md).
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

The R45 Project bisect freezes named endpoints and verifies each Run.
Project queries now select exact published Change Set endpoints. Continue
original storage lifecycle, portability and backup work before stretches.
The next candidate checks single-pass, atomic native CI artifact export.
The runtime artifact pool is separate; current storage observations authorize no removal. H60: reassess candidate, real platforms/providers
and defects. H66: aim for verified clean deliverables and accurate judging docs.

Run `bash scripts/qualify-local.sh --full`; use
`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full` for a private
exact candidate. See the [qualification map](qualification/QUALIFICATION_MAP.md),
[engineering index](README.md) and [deferred ideas](backlog/IDEAS.md).
[Prior checkpoint with historical evidence](https://github.com/insightlabs38-pixel/Ravel/blob/caa50e38401215503fd645e275d42e70aec7ae87c9eadbf2ba5805d61e00cfe3/planning/EXECUTION_STATE.md).
