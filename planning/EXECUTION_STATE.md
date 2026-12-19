# Ravel execution state

## Checkpoint: 19 December 2026, 19:20 UTC

- Code Olympics Endurance development ends **21 December 18:00 UTC**. Work in `develop` with one source writer. Leave earlier hosted runs and `main` alone. Releases, tags, and submission remain owner-controlled. ZeroS3 stays paused.
- The approved H12 directive supplements v2.2. Finish original implementation, research and qualification ahead of X1–X6. Public README and guides belong to the release phase; operational help and engineering evidence stay current.
- Resume from the actual remote HEAD and exact receipts, not this timestamp. The latest clean combined Linux gate and private build are exact `5684fc7`.

## Proven product path

- Native VCS: stage, commit, scoped status, switch, merge, replay and reversal, branch/tag, fast path history and provenance. Windows regular-file writes and recovery have real process-cut coverage; unsupported worktree modes or structure are not silently applied.
- Model C: independent repositories and writable workspaces, stable Changes, exact Snapshots, atomic cross-component Change Sets, protected publication and recoverable composition. Component refs stay independent.
- Exact Snapshot → guarded CI/watch → immutable artifacts → local deploy. Trusted host and digest-pinned OCI are distinct. Scoped cache reuse accelerates non-authoritative runs; protected validation still executes fresh. Failed updates keep the last healthy generation.
- Local Git SHA-1/SHA-256 exchange, exact named native archives, compact/thin Project archives and private verified restoration. Filesystem/S3 banks retain immutable objects with conditional refs; selected export need not fetch sibling payloads.
- Live packs are additive and verified. Opt-in v17 packed restore publishes a fresh repository only after exact closure and compatibility checks. No in-place loose retirement, global reader fencing, or authority to reclaim stored data.

## Exact evidence

- Real selected zlib (419 commits) and ripgrep prefix (290 commits) round-tripped the same Git tips under independent strict fsck. Full larger signed histories refused; ripgrep now identifies the exact offending commit and signature category without printing values. [Evidence and limits](subsystems/exchange/GIT_EXCHANGE.md#actionable-refusals-and-independent-histories).

- Restaging known large loose objects avoids flushing and rereading an unused temp copy, keeping exact source/storage verification and both live directory barriers. Real 22.98 MB repeated staging **81.24→51.74 ms** and mixed edits **89.14→57.03 ms**; separate small control is mixed. [Reproduction and limits](research/storage/LARGE_DUPLICATE_STAGE.md).
- Scoped staging reuses prepared index statements. The 8,192-path empty-index fixture used **143.01→112.11 ms** process CPU with exact receipts; the 128-path control is mixed. Actual Windows CLI scoped deletions passed [native portability](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50507700566/job/155844825851).

- Wide verified materialization preserves all alias and scope checks. Selecting one of 8,192 already-folded names used **11.50→8.97 ms** and **7.42→5.40 ms** process CPU in all six matched Linux/ext4 comparisons. Real Git source, mixed Unicode, late Unicode and dense controls all kept exact materialized receipts. [Evidence](research/vcs/WIDE_MATERIALIZATION.md).

- Recursive staging has an explicit scoped deletion mode. It records additions and physically absent committed paths in one index transaction, without changing worktree files. Linux real-history proof staged four exact moves and five removals while preserving a missing tracked file outside scope. [Scope and reproduction](subsystems/vcs/RECURSIVE_STAGING.md#explicit-scoped-removals).

- Wide native S3 controls (4 MiB and up) keep exact canonical checks without a full extra JSON copy. At 32,768 unique paths on pinned RustFS, selected byte receipts matched and median wall **91.1→63.9 ms** and CPU **64.3→47.9 ms** improved in all six comparisons; RSS changed modestly. Smaller controls are unchanged. [Real/isolated evidence](subsystems/exchange/S3_REMOTE.md#wide-native-project-controls).

- Ordinary branch switches support both tracked file/directory directions on the native Unix no-replace path. Linux/ext4 real-Git round trip with 192 sibling directories under a 96-FD cap, 16 explicit process cuts, exact old-CLI refusal, and dirty/foreign-entry controls passed. Windows topology and structural replay still refuse. Exact hosted macOS and both Linux jobs passed structural cuts; native Windows ordinary-file coverage passed.

- Scoped cache diagnostics preserve trust/replay/fresh-validation rules. Six rotated three-arm groups per input case kept all artifacts exact and replayed 5/3/0 tasks; the read-only report recorded 0/2/5 opt-in misses. Reports do not wait for an unrelated runtime DB writer. [Reproduction and scope](subsystems/ci/ISOLATED_DAG.md#inspecting-reuse-decisions).
- The mixed Project rollout switches native static and pinned Docker routes together. [OCI at 54dcf7e](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50502685147/job/155829300429) passed both old-route survival on failed rollout, viable preflight, healthy switch, eventual retirement and restart rollback.

- Unix same-pack positional verification at `43e0731` reduced p99 164→107 µs in eight controlled warm pairs while retaining the serial path and all identity checks. Exact native matrices and S3 passed.
- `6a8d2a8` divides one frozen file by exact checked hunks, with optional whole-file picks. Both Changes are created atomically; real 242-commit import with edits to a 369-line file split and rejoined to the exact full tree while refs, index, and original source stayed unchanged. Focused Linux/stack and all four native platforms passed; actual Windows partition and process-cut cases ran.
- `62ea731` signed portable action sets: six rotated real four-GCC-lane plus GNU ar pairs per case, absent producer, exact intermediate and final IDs. Equal inputs replayed five actions (3.99 s → 38 ms CPU); one edit replayed three; four edits replayed none. [Signing job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50497639210/job/155813724172) ran disagreement and donor-removed tests; CI, OCI and all four native platforms passed.
- `c7561cf` packed named restore: exact branch/tag identities and bytes through a real 242-commit history and an unrelated root; retained ext4 allocation 40.8 → 17.3 MB, slower restore. [Native Windows job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50497218168/job/155812441546) ran the named restore and cut tests. All four native platforms, CI, and RustFS passed.
- `5d2ba2b` single-stage packed restore preserves physical IDs and exact native closure while reducing mixed named-restore peak from **77.1 to 42.5 MB**; it is not a general latency win. Both receivers pass actual catalog and publication cuts. Exact clean Linux full gate **421 passed, 0 failed, 53 dedicated ignores**, 1 MiB stack and protected Project smoke. Exact hosted S3 and CI passed.
- `629dfea` directly verifies ordinary selected S3 files while streaming into the new private tree. Real 63 MiB Project input used 77→15 MiB peak process memory, byte-exact with a wall tradeoff. [RustFS job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50498931412/job/155817720910) passed six actual provider cases.
- `0795760` resumes exact segmented Project S3 reads from a bounded, rechecked local part stage. [Real RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50495606667/job/155807576733) independently restored 134,218,242 logical part bytes with no new part GETs on repeat. This is not an offline clone. `8c6ead0` eliminated a second whole-Blob transfer file for checked segments.
- `4d5971e` clean combined Linux gate: **409 passed, 0 failed, 53 dedicated ignores**, 1 MiB stack and protected dogfood. Streaming packed restore reduced peak scratch; real figures and controls are in [packed storage](subsystems/storage/BLOB_PACK.md). The APFS first-writer failure was fixed and verified across all four native hosts at `62dffa7`.
- Exact `38902e1` was a verified private Linux x86-64 full build: **454 passed, 0 failed**, strict lint, 1 MiB and protected Project workflow. The extracted binary independently compared structural merge against Git and preserved ordered JSON results. [Build proof and digest](qualification/LOCAL_PACKAGE.md#earlier-private-full-build-38902e1).
- [Qualification map](qualification/QUALIFICATION_MAP.md) records earlier exact milestones and provider/platform boundaries. The [deferred ideas](backlog/IDEAS.md) are not shipped capabilities.

- Explicit deep frozen pool audits can report the largest unseen loose files with a bounded exact ranking. The real two-member dogfood independently matched on-disk sizes without changing any object; a late-publication test demonstrates why the report grants no reclamation authority. [Scope and reproduction](subsystems/storage/SHARED_POOL.md).

- Exact closure verification reuses only a codec context for bounded metadata frames. Real ripgrep process CPU **30.55→22.78 ms** in all ten matched pairs with identical receipts. [Evidence](research/storage/METADATA_WALK_DECODER.md).

- Standalone first-parent bisect now supports budgeted explicit Unix probes, with exact frozen provider/config and resumable Run IDs. A 315-commit Git-derived fixture found the injected boundary in five fresh Runs without touching the dirty checkout. Local trusted-host and the [actual hosted OCI reserved-status regression](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50511506034/job/155856609321) passed. [Evidence](subsystems/project/PROJECT_BISECT.md#standalone-repositories).

- Exact standalone S3 clone resume now reuses checked segmented bytes from an explicitly pinned Unix stage. A process exit and saved-part corruption both left the destination absent; real RustFS repeat verified all **67,633,152** reused bytes with zero part bytes fetched. [Scope](subsystems/exchange/S3_REMOTE.md#resume-standalone-segmented-clones).

- Read-only verification now accepts exact pending topology switches and rejects a valid-but-substituted row before any recovery write. Both directions passed prepared, backup-cut and resumed checks; previous source reproduced the false refusal. [Scope](subsystems/vcs/WORKTREE_RECOVERY.md#switching-between-a-file-and-a-directory).

- Explicit keyed JSON merges now combine independent fields inside one unchanged, ordered array. The real 35-row CMake preset holdout matches every value and original order; membership edits and conflicting fields still refuse. [Scope](subsystems/vcs/JSON_DIFF.md#explicit-keyed-ordered-arrays).

- Ordinary Linux/macOS merge advances now use the same no-replace topology journal. A 294-commit real Git fixture independently matched the resulting tree, preserved both ordered parents and source ref, and exercised 192 sibling directories under 96 FDs. The native process-cut tests also cover fast-forward collapse. [Scope](subsystems/vcs/WORKTREE_RECOVERY.md#ordinary-topology-merges).

- Pure static Project composition shares large identical verified bodies only inside one generation. Three mounts with a real archive retained **29.39→9.80 MB** of payload, exact bytes; quiet construction was **20.00→6.51 ms** median while controls were flat. [Evidence](subsystems/deployment/PROJECT_STATIC_ROLLOUT.md#shared-bytes-within-one-verified-generation).

- Standalone clone/fetch stream large ordinary raw S3 bodies into exact native staging. Real 63 MiB loopback clones used **78.35→16.22 MiB** peak process RSS and **446→315 ms** wall in six matched pairs; exact receipts and output. Smaller and segmented paths are unchanged. [Evidence](subsystems/exchange/S3_REMOTE.md#large-ordinary-blobs-in-standalone-clone-and-fetch).

- The same exact raw transfer path now covers Project and selected-component receivers. Real 63 MiB cases cut peak RSS below **17 MiB** in both; full Project time was mixed, selected-component wall improved in five of six pairs. [Proof](subsystems/exchange/S3_REMOTE.md#large-raw-records-in-project-bank-receivers).

- Single-repository S3 Project restores now write the verified final private pool directly. The exact 63 MiB fixture accounted **259,168→130,120** output blocks; the two-repository control retained independent copies and unchanged output counts. [Proof](subsystems/exchange/S3_REMOTE.md#direct-private-restore-for-one-native-repository).

- S3 listings batch checked ref reads without changing sorted output or disappearance rules. The real 256-ref loopback inventory took **218→117 ms** median, all exact, with one ref unchanged. [Evidence](subsystems/exchange/S3_REMOTE.md#checked-branch-listing-batches).

- Explicit Project history intervals now verify through the named ancestor without traversing older rows. The 320-Snapshot real Git-derived CLI fixture returned identical complete JSON; last-four median wall **8.32→4.06 ms**, full-range control flat. [Proof](subsystems/project/PROJECT_HISTORY.md).
- S3 branch listing can target one explicit Project UUID without touching standalone refs or downloading content. Native tests check scope and wrong-Project rejection; the actual RustFS CLI fixture checks that default standalone and Project heads remain independent. [Scope](subsystems/exchange/S3_REMOTE.md#list-an-explicit-project-namespace).

- Exact `1564fbf` was a verified private Linux x86-64 full build: **460 passed, zero failed**, plus strict lint and 1 MiB stack. The extracted binary matched all 80 Project history receipts; hosted RustFS passed at the same source. [Package proof](qualification/LOCAL_PACKAGE.md#earlier-private-full-build-1564fbf).

- Native `.ravelignore` can express one literal basename at any depth. The real Git-derived monorepo fixture matched 96 expanded path rules exactly and covered all 1,100 output roots with one rule, without hiding tracked edits or changing explicit staging. [Proof](subsystems/vcs/WORKTREE_IGNORE.md#monorepo-holdout).

- Explicit `git import --checkout` prepares the exact native worktree and history before publishing one new directory. Linux process cuts, actual SHA-1/SHA-256 fixtures, and 24 real-byte comparisons passed. This is a safe migration convenience, not a speed claim. [History and mode scope](subsystems/exchange/GIT_EXCHANGE.md#import-an-immediately-usable-working-tree).

- Recent CI Run lists now show one consistent database snapshot. The 100-row actual local workflow took **21.69→7.85 ms** median with exact receipts, including failed Runs and verified replays. [Proof](subsystems/ci/RUNTIME_DIAGNOSTICS.md#consistent-recent-run-receipts).

- Multi-repository Linux S3 restores can adopt a checked large Blob only when exactly one native pool owns it. Disjoint 24 MiB pairs accounted **198,360→100,040** output blocks; three controls kept identical counts, and shared files kept separate inodes. [Exact proof](subsystems/exchange/S3_REMOTE.md#exclusive-large-objects-in-a-multi-repository-restore).

- CI task logs have an exact bounded tail. An actual 1.04 MB stream returned the last three lines in 43 bytes, preserving the full-stream default. [Evidence](subsystems/ci/RUNTIME_DIAGNOSTICS.md#inspect-just-the-end-of-a-task-log).

- Exact `0b4cc19` was an earlier verified private Linux x86-64 full build: **469 passed, zero failed**. The unpacked binary repeated protected Project workflows and 40 exact log-tail checks. Git checkout also passed independent Windows, macOS and both Linux jobs on its corrected source. [Package digest and provider scope](qualification/LOCAL_PACKAGE.md#earlier-private-full-build-0b4cc19).

- Selected-component S3 clones now index the checked descriptor once. The 384-Snapshot real Git-derived repeat used **25.08→18.23 ms** CPU in all eight pairs; complete Project restore remains unchanged. [Evidence](subsystems/exchange/S3_REMOTE.md#checked-inventory-for-a-selected-component).

- Native verification reuses checked Commit trees within one invocation when Project pins repeat. On the 384-pin real history, deep CPU **29.73→21.52 ms** in all eight repeat pairs; every pin and native object still checked. [Proof](research/storage/REPEATED_PIN_VERIFY.md).

- Project archive readers compare wide canonical headers with bounded scratch. The 7.60 MB header repeat used **33.97→30.48 MiB** peak RSS in all eight matched full restores; refs and exact bytes remained verified. [Proof](research/exchange/PROJECT_CANONICAL_WIRE.md).

- Exact `71018a3` was an earlier qualified private Linux x86-64 full build: **474 passed, zero failed**, strict lint and 1 MiB. The extracted release independently restored and deep-verified 1,728 Snapshots and exact refs across 16 component repositories. [Archive digest](qualification/LOCAL_PACKAGE.md#earlier-private-full-build-71018a3).

- The Unix parent-handle reuse experiment helped a dense tracked-status board but did not establish safe, consistent improvement for an ordinary checkout. Native status remains unchanged. [Held patch and matched reports](research/vcs/STATUS_PARENT_HANDLE.md).

- Actual 355-commit Change splits reuse one deep walk across both partition roots: file CPU **203→120 ms**, hunk CPU **189→114 ms**, exact atomic outputs and effectively flat tiny control. [Evidence](research/vcs/CHANGE_SPLIT_JOINT_VERIFY.md). Repeated static Artifact routes reuse the checked manifest inside one generation: 32-route repeat **11.16→6.69 ms** CPU in ten pairs; other deployment shapes did not establish a broad win. [Evidence](research/deployment/PREVIEW_MANIFEST_REUSE.md).

- The explicit keyed-array merge can carry an unambiguous insertion while another side changes a contained row, without inferring competing order. The real 35-row preset holdout passed comparison in both directions, explicit native resolve/continue, ordered parents and deep verification. [Scope](subsystems/vcs/JSON_DIFF.md#explicit-keyed-ordered-arrays).

- Exact `2a9a31a` was qualified with **476 passes, zero failed** and extracted private Linux CLI verification for the actual preset merge and both exact partition paths. [Archive digest](qualification/LOCAL_PACKAGE.md#earlier-private-full-build-2a9a31a).

- Remote Project discovery verifies exact metadata without component object reads. Full, selective and resumable Project transfers accept an explicit expected Snapshot and refuse a changed source ref before staging. Exact `5684fc7` private Linux build passed **477 tests, zero failed**, plus a fresh extraction's metadata-only and guarded full-restore receipts. [Build digest](qualification/LOCAL_PACKAGE.md#current-private-full-build) and [remote exchange scope](subsystems/exchange/SPARSE_PROJECT_EXPORT.md).

## Next

- Continue original storage and portability work. No reclamation or public release is authorized. The 256 KiB S3 output-buffer prototype was held; optional warm packaging reproduced both known private archives byte-for-byte.
- Continue original storage lifecycle, portability and backup depth before X1–X6. No unrelated ref promotion. Use `bash scripts/qualify-local.sh --full` for combined Linux and `bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full` for an exact private candidate.
