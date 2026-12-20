# Ravel execution state

## Resume from exact remote `develop`

Code Olympics Endurance ends **21 December 2026 at 18:00 UTC**. Keep
one writer on `develop`; leave `main`, earlier CI runs and ZeroS3 alone.
The owner controls the video merge, public releases and submission.
H12 and H33 supplement v2.2. Work from evidence, not prompt labels.

## Qualified checkpoints
- **Integrated Linux** `f5b92ec`: 791 passed, zero failures, 94
  deliberate ignores. Unchanged 1 MiB stack and all integrated dogfoods
  passed. Native Linux restricted static, real OCI and Windows offline
  pin-backup checks passed independently. [Exact platform receipts](qualification/QUALIFICATION_MAP.md).
- **Mixed guarded storage** `9373683`: real Ravel + QOI live pack
  1,286,144→16,384 allocated bytes with four kept Blobs, five
  interruption cuts, old reader and offline Snapshot proof. The
  independent 205-record backup remains. [Receipt](research/storage/GUARDED_MIXED_PACK_RAVEL_QOI.json).
- **Integrated Linux** `9d6097b`: 786 passed, zero failures, 94
  dedicated ignores. All integrated workflows and 1 MiB stack passed.
  The real linked ripgrep/QOI review carried an exact Gitlink through
  14,269 strict-checked Git objects with both working repositories intact.
  [Receipt](research/exchange/GIT_LINKED_REVIEW_GITLINK_RIPGREP_QOI.json).
- **Guarded packed release** `241438e`: exact back-up and root proofs
  retired 201 packed-only records, verified by an independent receiver,
  an older reader, offline Snapshot recovery and four interruption cuts.
  [Receipt](research/storage/GUARDED_UNSEEN_PACK_RAVEL_QOI.json).
- **Integrated Linux** `26c1b1f`: 783 passed, zero failures, 94
  dedicated ignores. Includes offline Git donors and verified loose
  backup release; 1 MiB and three integrated dogfoods passed. The
  native Windows provider workflow is separate from this Linux result.
- **Integrated Linux** `d49b82f`: 781 passed, zero failures, 94
  dedicated ignores. Protected Project, rollout, offline historical
  preview, thin restore and 1 MiB CLI passed. Exact GNU Windows
  all-target cross-check passed, not native runtime qualification.
  [Packed million-object Git receipt](research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json).
- **Guarded loose archive release** `5506a8f`: release requires exact,
  independently verified backup outside the pool. Ravel + QOI retired
  201 archived names after three interruption cuts were qualified.
  [Receipt](research/storage/GUARDED_UNSEEN_LOOSE_BACKUP_RAVEL_QOI.json).
- **Offline Git donors** `56caa90`: ripgrep restored 14,201 missing
  objects from an explicit local donor without a usable promisor.
  The exact packed Git return passed strict fsck.
  [Receipt](research/exchange/GIT_OFFLINE_BRIDGE_RIPGREP.json).
- **Integrated offline Linux** `696724c`: 775 passed, zero failures, 94
  dedicated ignores. All three workflows and 1 MiB CLI passed. Includes
  exact Gitlink bridge, guarded quarantine/restore, and non-monotone
  queue triage. [Real QOI queue evidence](research/project/QUEUE_TRIAGE_QOI.json).
- **Integrated Linux** `0419d9f`: 769 passed, zero failures, 94 dedicated
  ignores; all three dogfoods and 1 MiB CLI passed. Optional guarded format
  5 used 19.6% less allocated disk than guarded format 4 on the same
  15,199-object Ripgrep + QOI recovery. Both verified exact.
- **Linux package paths:** the private full `c117053` demo remains pinned.
  The independently unpacked `0419d9f` static musl core has no shared
  ELF interpreter or dependencies. [Exact packages](qualification/LOCAL_PACKAGE.md).
- **Native Windows:** read-only S3 seed and trusted isolated DAG timing
  dispatch passed on their respective exact sources. [Qualification](qualification/QUALIFICATION_MAP.md).
- **Integrated Linux** `ed7f01f`: 766 passed, no failures, 94 dedicated
  ignores. Protected Project, coherent rollout, exact thin restore,
  offline historical preview and 1 MiB CLI passed. GNU Windows exact
  all-target cross-check passed; not native runtime qualification.
- **Guarded offline recovery** rebinds all 128 owners without losing
  staged data. Retaining Blob packs used 25% less allocated space on
  the paired fixture. A separate 15,199-object Ripgrep + QOI test
  preserved a 96 MiB file and proved the guard across the metadata
  grouping threshold. [Real-histories receipt](research/storage/GUARDED_PACKED_RIPGREP_QOI.json).
- **Integrated Linux** `88c5a06`: 759 passed, no failures, 94 dedicated
  ignores; 1 MiB CLI, protected Project, coherent rollout, thin restore
  and offline historical preview. GNU Windows all-feature/all-target
  cross-check passed; not native execution.
- **Guarded pack quarantine**: moved one wholly superseded pack into
  a verified quarantine and updated 113 legacy locators on Ravel + QOI.
  Active routes and roots stayed exact; the archive remains on disk.
  [Real receipt](research/storage/GUARDED_PACK_QUARANTINE_REAL.json).
- **Guarded duplicate compaction:** a Ravel + QOI Project retired 226
  exact duplicate loose files without changing any roots, locators or
  packs. Both native readers verified, and the Project Snapshot recovered
  offline. This is not unreachable-object or pack GC.
  [Real receipt](research/storage/GUARDED_LOOSE_COMPACTION_REAL.json).
- **SQLite replacement on Linux** `4c44c0d`: 753 passed, no failures,
  94 dedicated ignores; 1 MiB CLI, protected Project, exact thin restore,
  last-healthy recovery, and offline historical preview. The executable
  reports SQLite 3.51.3. An ordinary upgrade of copied 3.48.0 state
  preserved both saved Run receipts and verified a new successor.
  [Upgrade evidence](qualification/SQLITE_WAL_ENGINE.md).
- **Local transfer holdouts:** exact paired receipt parity over real
  ripgrep (SHA-1) and Ravel (SHA-256) Git histories, with verified
  destination closures. [Reproducer and data](research/exchange/LOCAL_TRANSFER_REAL_FRONTIERS.md).
- **Duet integration on Linux** `1a4e82c`: 744 passed, no failures, 94
  dedicated ignores; 1 MiB CLI, protected Project, coherent rollout and
  exact thin restore. The separate 520 MiB artifact lane and 24 runner
  race stress loops passed on the same build. Later fixes have focused
  evidence, not this combined count.
- **Wide publication:** one staged file committed above 1 million
  historical Blobs, then an exact branch and tag were created with the
  explicit graph budget. The default still refuses without moving the tip;
  every successful operation keeps complete verification.
  [Disposable proof](qualification/WIDE_PUBLICATION_BUDGET.json).

- **Duet integration on Linux** `379dd32`: 724 passed, no failures,
  93 dedicated ignores; 1 MiB stack, protected Project and exact thin
  restore held. Later task cache and transfer changes have focused receipts.

- **Integrated Linux checkpoint** `843ab58`: 704 passed, no failures,
  91 dedicated ignores; strict qualification, 1 MiB CLI, protected
  Project, coherent rollout, exact thin restore and last-healthy recovery.
  Later features are tracked by their focused receipts, not this count.
- **Wide Windows checkout**: [native Windows 2022 at `04ef6fd`](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50656346723/job/156309030583)
  checked exact names without enumerating siblings and still refused case
  aliases and read-only changes. Filesystems without an exact handle
  spelling retain bounded enumeration.
- **Video build:** exact private full Linux x86-64 `8e84d38`: 676 passed,
  no failures, 88 dedicated ignores and the 1 MiB CLI gate. The unpacked
  binary independently passed pinned offline Git rehearsal and QOI
  archival rebuild with the original sources gone.
  [Digest and scope](qualification/LOCAL_PACKAGE.md).
- **Native Windows:** [`a654a9f` on Windows 2022](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50642073181/job/156264275882)
  passed overlapping isolated Jobs, exact Project development, failure
  propagation, cancellation and interruption. Protected preview remained
  non-authoritative. No sandbox, OCI, or Windows host-cache claim.
- **Windows Git export:** [native Windows 2022 at `43ffe86`](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50663612649/job/156331655728)
  matched Git's literal link-file output without requiring or creating
  symlinks. Linux amd64/arm64 and macOS portability also passed at that
  exact revision. Native Windows 2022 at `f1e7639` also passed
  selected Gitlinks/LFS, patch budget, scratchless checking and Project edits.
- **Wide native Project:** [QEMU + QOI over RustFS](research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json)
  restored two independent owners, 328,390 objects, 6.73 GB decoded into
  2.14 GB allocated, with the original Project offline. Both exact pins
  and all 13 current QEMU Gitlinks matched. Compact catalog 18.01 MB
  versus 46.74 MB for the earlier same-history plain layout. Ref-free
  whole/selected recovery also passed against independent Garage.
- **Packed S3 placement**: [RustFS](research/exchange/S3_PACKED_PROJECT_PLACEMENT_RUSTFS.json)
  recovered 10,522 objects with both owners offline, reducing allocated
  storage from 214.5 MB to 113.5 MB. The selected receiver put a 72 MiB
  Blob in its own pack at a 2 MiB soft target. A
  [ref-free Garage mirror](research/exchange/S3_PACKED_PROJECT_PLACEMENT_GARAGE.json)
  verified whole and selected restores plus the missing-page refusal.
- **Portable history:** exact archive recovery reached 32,769 native refs
  and 4,203 retained Project Snapshots. A charged 1,002,915-object native
  archive restored in two verified packs with the sender offline.
  [Exchange evidence](subsystems/exchange/BACKUP_VERIFY.md).
  A separate [million-object Project](research/exchange/WIDE_PACKED_PROJECT_OBJECT_COUNT.json)
  recovered 1,012,503 typed objects in two independent owners.
- **Git interop:** exact SHA-1/SHA-256, historical Gitlinks, detached
  relative worktrees, reftable, pinned offline donors and LFS projection.
  A mixed QOI graph over one million objects round-tripped to packed
  Git with strict fsck; real shallow/partial rehearsal checked exact
  reviewed refs after the live branch moved with no network.
  [Scope and receipts](subsystems/exchange/GIT_EXCHANGE.md).
- **Fresh Git links:** [ripgrep](research/exchange/GIT_NATIVE_LINK_CHECKOUT_RIPGREP.json)
  imported 2,381 commits with its real directory link, then returned the
  exact Git tip and link. Native status was clean. Windows literal export
  remains separate from native Linux/macOS link checkout.
- **Scoped offline edits:** detached Project data preserves each selected
  component's immutable pin. Real Ravel/QOI capture, sealed Project preflight,
  and independent writable adoption left the Project Snapshot unchanged.
  [Holdout](research/project/PINNED_EDIT_PREFLIGHT_RAVEL_QOI.json).
  [Standalone selected staging](research/vcs/SELECTED_PATCH_MILLION_PATHS.json)
  committed one 426-byte patch beside 1,048,576 unrelated paths.
- **Model C and CI:** native self-hosting rebuilt Ravel exactly twice with
  an independent QOI companion. The companion-only Change reused the
  engine output and freshly compiled QOI. Protected publication still
  needs fresh evidence; causal disjoint search and exact Change Set
  rollout queries are observational. [Self-host receipt](research/ci/SELF_HOST_RAVEL_QOI.md).
- **Release recovery:** branch roles must name actual archived refs;
  preview and deployment share verified loopback request admission;
  aggregate release output cost is admitted before hashing. Offline
  rebuild and generation comparison distinguish reproducible artifacts
  from process- or working-directory-sensitive outputs and preserve the
  last healthy deployment. A [packed offline release](research/deployment/PACKED_RELEASE_SOURCE_RAVEL_QOI.json)
  verified 10,525 source objects and rebuilt matching output; a
  [manifest-only inspection](research/deployment/RELEASE_ADMISSION_RAVEL_QOI.json)
  reports wire and logical admissions without validating payloads.
  [Qualification map](qualification/QUALIFICATION_MAP.md).

## Next

- Retain the exact Linux video candidate while advancing significant
  product gaps. Check the actual provider and platform outcomes on each
  relevant commit; never cancel an older attempt merely because work moved.
- H60 (21 Dec 06:00 UTC): review release health. H66 (12:00 UTC): have
  concise judging docs, checksummed builds and the one-command gate ready.
  Preserve time for owner review, and stop judged work at 18:00 UTC.
- No public release, submission, main promotion or filming without owner
  authorization. Do not enable implicit remote reads, unguarded object
  reclamation, unqualified isolation, or in-place Windows topology.

Run `bash scripts/qualify-local.sh --full` or the
[native Windows gate](qualification/QUALIFICATION_MAP.md).
