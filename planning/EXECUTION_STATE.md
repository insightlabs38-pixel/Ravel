# Ravel execution state

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. Work from
the exact remote `develop`, one writer. Preserve CI attempts; do not promote
`main`, release, film, submit, or resume ZeroS3. H12 and H33 supplement v2.2.

## Integrated paths

- Native VCS and two-owner Projects keep Component and Change identities
  independent. Exact Project Snapshots bind protected CI, local rollouts,
  exchange, and offline recovery. [Architecture](decisions/ARCHITECTURE.md).
- Local Git exchange covers actual SHA-1 and SHA-256 histories, explicit offline
  recovery, and checked attached and detached linked reftable selection. Real
  ripgrep/QOI strict fsck verified 1,434 objects after a native Gitlink batch
  added, repinned and removed exact dependencies with the donor offline.
  Committed review shows exact Gitlink changes without a donor.
  [Git scope and evidence](subsystems/exchange/GIT_EXCHANGE.md).
- Native Project exchange recovered 328,390 objects (6.73 GB decoded) from
  real QEMU/QOI on RustFS, preserving both owner pins and 13 Gitlinks.
  Independent Garage verified whole and selected packed recovery.
  [Provider qualification](subsystems/exchange/S3_REMOTE.md).
- Large storage is not only opt-in measurements: a verified million-object
  history took about 202 MB packed versus 4.25 GB allocated loose. Guarded
  mixed-pack maintenance keeps exact supplied survivor and backup sets.
  [Import](research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json) and
  [guarded retirement](research/storage/GUARDED_MIXED_PACK_RAVEL_QOI.json).
- Native backups can be inspected without payload reads, fully checked without
  writing scratch repositories, or used to recover selected historical files
  with an independent Project/Snapshot pin. A raw or compact Project
  archive can atomically recover mounted files from different owners;
  both forms returned four exact files from independent Git histories. [Scope](subsystems/exchange/BACKUP_VERIFY.md).
- The three audit fixes are in: branch roles must occur in restored refs,
  loopback request admission is shared, and artifacts have aggregate
  pre-I/O admission. Offline historical artifacts can serve exact ranges
  without source or Runtime. [Backup receipt](research/deployment/ROLLOUT_ARTIFACT_BACKUP.json).
- Pinned backend fallback can restore both routes without changing the failed
  desired generation. [Real Docker job at 79973db](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50705914163/job/156465251428).
  Opt-in warm standby reused the exact previous process in
  [real Docker qualification](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50710504737/job/156479692217).
  This does not roll back application data.
- Optional Linux restricted static execution has real enforcing-kernel proof
  for standalone and Project workloads; it is not a general sandbox or
  protected validation. [Provider scope](subsystems/ci/NATIVE_STATIC_POLICY.md).

- An explicit output-directory declaration captured all 1,150 files of
  pinned Ravel Rustdoc in one verified standalone artifact. It served an
  exact loopback range; an older reader refused the new declaration
  before creating a Runtime.
  [Real qualification](research/ci/ARTIFACT_TREE_RUSTDOC.json).
- Fixed-size independent Zstd frames made small offline projections cheaper
  to decode but significantly expanded real Ravel/QOI backups. Neither
  archive format nor default changed.
  [Held experiment](research/exchange/PROJECT_ARCHIVE_SEEKABLE_GEOMETRY.md).

## Qualification

- Exact `3de2803`: 804 combined Linux tests passed, zero failures, 97
  dedicated ignores, both targeted reftable cases, the unchanged 1 MiB
  stack, and the protected build/fetch/rollback dogfoods. The same source
  passed [native Windows trusted Gitlink execution](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50713351143/job/156488668594)
  and [real Docker standalone artifact lineage](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50713351185/job/156488669159).
  Older failing Windows startup attempts are retained; the fix split
  parser frames without changing flags or increasing the native stack.
- Exact `e3ade72`: 798 combined local tests passed, 0 failures, 97 dedicated
  ignores, both targeted reftable cases, unchanged 1 MiB stack and integrated
  dogfoods. Hosted default, Signing, S3 and Windows trusted pipeline passed.
  The first hosted OCI attempt timed out during two initial Docker startups;
  both [the failed attempt](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50706439613/job/156466902320)
  and [passing exact retry](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50706439613/job/156469901592)
  are retained. No deadline or coverage was changed.
- Exact `e5a74dc` completed all four native portability jobs, covering linked
  reftable and the Windows-safe exchange boundary. Windows also has real
  RustFS coverage for 513 MiB Blobs and read-only retry seed. In-place
  file/directory topology and writable S3 retry staging are not supported
  on Windows. [Qualification map](qualification/QUALIFICATION_MAP.md).
- Exact private static `e3ade72` independently cold-unpacked, carried four
  compiled options, and passed native 1 MiB, portable demo, and compact
  historical path recovery. Earlier `7d249b4` separately qualified real
  RustFS interrupted resume. The owner’s video build is unchanged.
  [Exact package digests](qualification/LOCAL_PACKAGE.md).
- `python scripts/portable_demo.py RAVEL` runs with an installed binary:
  native switch, exact local clone, preserved dirty workspace state,
  historical path recovery and independent full two-owner recovery.
- Run `bash scripts/qualify-local.sh --full` on Unix or
  `python scripts/qualify-windows.py` for native Windows lanes.
  Docker, kernel confinement and real loopback S3 are separate checks.

## Remaining

- Keep the distinction between explicit backed-up guarded retirement and
  general Runtime GC. Only verified exact plan/pin authority grants the
  former. [Limits and held work](backlog/IDEAS.md).
- Original advanced research includes shipped scoped R39/R40, R41/R45
  causal evidence, R42 recovery, and R47 selective exchange. No claim
  that every advanced direction or H12 X1–X6 is complete.
- H60 (06:00 UTC): review exact candidate health and evidence. H66
  (12:00 UTC): concise judge instructions and an exact checksummed build
  ready for the owner. Keep release and submission decisions separate.
