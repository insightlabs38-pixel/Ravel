# Ravel execution state

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. Normal
implementation stops at **17:45 UTC**; then verify the selected public
source, exact milestone evidence, and downloadable release. The final
directive authorizes non-destructive verified promotions to `main`
and versioned GitHub Actions releases. It does not authorize submitting
to the organizer, and there is no video requirement. The owner authorized normal development on `main` after a verified
promotion. Continue with one exact writer, preserve CI attempts, and keep
ZeroS3 paused. An independent version must identify the final judged
commit. After 17:45 UTC only an actual bug or red CI justifies a
development correction before the 18:00 UTC end.

The [public documentation](../../../README.md) is separate from this
historical execution archive. Check the active development and release
refs rather than assuming that the contents of this note are a live manifest.

## Exact release and portability checkpoints

- [Ravel v0.1.0](https://github.com/insightlabs38-pixel/Ravel/releases/tag/v0.1.0)
  is a verified public fallback. The immutable tag identifies
  `cf919224d683d58fd58673ac713cababc886e4d04d331a415bad2200b4d423e3`.
  The release reuses six successful native package artifacts; anonymous
  API, tag, download manifest, and all package hashes agree. The Linux
  x86-64 full static archive was independently downloaded, checked, and
  unpacked; its executable reports the exact tagged source.
  [Independent receipt](qualification/PUBLIC_FALLBACK_V0_1_0.json).
- [Third manual hosted milestone](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50733218423)
  qualified `309f2ea`: 853 passed tests including both dedicated reftable
  cases, zero failures, the 1 MiB CLI stack guard, protected Project CI,
  exact offline recovery, and last-healthy restart. The non-force main
  promotion carried the complete technical manual.
- The [technical manual](../../../README.md) contains twenty narrative
  pages with runnable repository, Project, CI, signature, artifact, and
  recovery walkthroughs plus an independent generated command reference.
  Core material is public Markdown, not duplicated in a separate site.

- Manual hosted [release-readiness milestone](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50728437004)
  at public-docs revision `310fdc3` passed 829 tests, including both
  separately run reftable cases, with zero failures, the unchanged 1 MiB
  stack and protected/offline Project dogfoods.
- The initial [publication run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50728412612)
  built and verified all six native packages, but its write-scoped
  workflow token could not tag the older source. No asset was claimed
  public. The release workflow now binds an untagged request to the exact
  public main tip and does not overwrite an existing tag or asset.
- Native Windows [repeated contention](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50728525295/job/156536815271)
  passed 40 test rounds of the simultaneous membership/ref operations
  and supervisor process exit, at `645795b`. At `a5aea3a` the
  [extended hosted test](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50729513934/job/156539916483)
  repeated those 120 cases and passed 20 cold-Project rounds with four
  separate writers and two separate readers per round. The old SQLite
  error did not reproduce; no production locking fix is asserted.

## Integrated paths

- Native VCS and two-owner Projects keep Component and Change identities
  independent. Exact Project Snapshots bind protected CI, local rollouts,
  exchange, and offline recovery. [Architecture](decisions/ARCHITECTURE.md).
- Local Git exchange covers actual SHA-1 and SHA-256 histories, explicit offline
  recovery, and checked attached and detached linked reftable selection. Real
  ripgrep/QOI strict fsck verified 1,434 objects after a native Gitlink batch
  added, repinned and removed exact dependencies with the donor offline.
  Committed review shows exact Gitlink changes without a donor.
  One exact Snapshot can also export independently usable, packed Git
  repositories for selected owners in different object formats, without
  moving source refs. An independently pinned receipt can adopt those
  exact Git histories as a fresh native Project without source authority.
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

- Exact committed development definitions ignore dirty worktrees and
  pin one repository Commit or Project Snapshot. Real Docker refused
  live retargeting and accepted a new pin after shutdown. Exact per-service
  tracked inputs now mount read-only at a fixed path; restarts still used
  those bytes after both owners went offline in the
  [hosted Docker test](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50724088071/job/156522788248).
  Explicitly approved larger per-service resources retain hard limits;
  the [actual Docker job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50726218308/job/156529538879)
  reported the configured CPU, memory, swap and PID settings.
  [Scope](subsystems/development/DEV_ENVIRONMENT.md).
- Exact content-only backup import restores an artifact into independent
  Runtimes, without a Run, cache claim or release approval. The same
  12-byte file projects from local storage and portable or offsite
  backups. [Local proof](research/ci/ARTIFACT_PROJECTION_RAVEL.json);
  [direct RustFS projection](research/exchange/S3_PIN_BACKUP_PROJECTION_RAVEL.json)
  read 15.58 MB of a 74.30 MB encoded archive without staging the rest.
  A [Garage read-only mirror](research/exchange/S3_PIN_PROJECTION_GARAGE.json)
  holding only the selected parts recovered exact output; complete fetch
  correctly refused the same incomplete mirror. Whole pin sets can also
  install directly into an independent Runtime in one transaction,
  without exposing partial metadata or staging the full encoded pack.

## Qualification

- Exact `fde2889`: 825 integrated Linux tests including both dedicated
  reftable checks, no failures, 100 dedicated ignores, unchanged 1 MiB
  stack, and protected build/fetch/rollback and independent historical
  artifact recovery. Hosted default, OCI and native Windows trusted
  pipeline passed. [Qualification map](qualification/QUALIFICATION_MAP.md).
- Exact `f873548` is an independently unpacked static Linux fallback.
  807 local tests, no failures; native Windows pipeline directly tested
  the large spooled static artifact and all four native portability
  jobs succeeded. Its private archive and separate checksum were sent
  to the owner; no public package or change to the older video pin.
- Exact `c7e955f` passed all four native portability jobs, including
  [Windows exact development definition](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50718069602/job/156503718178).
  [Real Docker](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50718069618/job/156503718332)
  ran the exact pinned lifecycle tests. Windows validation does not
  qualify Docker Compose operation on Windows.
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
