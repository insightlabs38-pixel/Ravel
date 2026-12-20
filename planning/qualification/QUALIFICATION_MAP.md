# Qualification map

`bash scripts/qualify-local.sh` runs the locked default suite and protected
local workflow. Use `--full` for all optional features and local tests.
On Windows, `python scripts/qualify-windows.py` runs the native
portability, read-only S3 seed and trusted-host lanes with Rustup 1.85.1
and recent Git for Windows already installed. This is not a Docker, RustFS, or sandbox
qualification. `--plan` prints the commands without claiming execution.

Docker and RustFS use separate real provider lanes. A green earlier
checkpoint does not substitute for an exact later build.

| Current evidence | Supported scope |
| --- | --- |
| Exact `c117053` private full Linux | 767 tests, zero failures, 94 dedicated ignores; 1 MiB CLI, protected workflows, and independently unpacked offline 32-owner packed-pool recovery. The binary needs glibc 2.39 or later. |
| Exact `fe06d24` [native Windows 2022](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50684482639/job/156397299826) | Native Windows Job scheduling consumed provider-local timing hints and preserved the exact artifacts and coverage. Test controls dispatch order, not elapsed time. |
| Exact `c8dc913` [native Windows S3 seed](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50682503913/job/156391077836) | Exact pinned read-only cache seed with no directory writes; not a Windows live-provider or writable-resume qualification. |
| Exact `e3c0bd5` private full Linux | 659 tests, zero failures, 88 dedicated ignores; 1 MiB CLI, protected dogfood, independently unpacked offline QOI and last-healthy deployment. [Build checksum](LOCAL_PACKAGE.md). |
| Exact `a654a9f` [native Windows 2022](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50642073181/job/156264275882) | Eight native pipeline tests passed, including overlapping independent Jobs, exact output handoff, non-authoritative isolated Project development, cancellation and abrupt-owner recovery. Protected preview also passed. No Windows timing, OCI, or cache claim. |
| [Both QEMU and QOI on RustFS](../research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json) | Whole packed restore verified 328,390 objects (6.73 GB decoded) with the original Project offline, both exact pins and all 13 QEMU Gitlinks. Allocated repository files used 2.14 GB. |
| Exact `05c4845` private full Linux build | 532 tests passed, no failures, 66 dedicated ignores; 1 MiB stack, protected Project workflow, independent exact filesystem ancestry, offline shared-pool move and stale-root refusal. [Archive and installed proofs](LOCAL_PACKAGE.md). |
| Exact `0f58cf7` [native package checks](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50568914035) | All six checked profiles restored the offline two-owner Project from independently unpacked ZIPs. Windows x64 and Apple silicon core each matched a second build byte-for-byte. Windows ARM64 and Intel macOS qualified core; Windows x64 and Apple silicon also qualified full. [Exact targets and digests](NATIVE_PACKAGE_TARGET_MATRIX.json). Compiled optional features do not prove installed providers. No public artifacts. |
| Exact `a4e31e9` private full Linux build | 511 tests passed, no failures, 65 dedicated ignores; 1 MiB, protected Project dogfood and installed exact packed clone and read-only native storage observation. [Archive digest](LOCAL_PACKAGE.md#current-private-full-build). |
| Exact `a4e31e9` [hosted RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50554922048/job/155992090089) | 8 actual-provider tests passed, separately from the installed local storage test. |
| Exact `46eb0b9` private full Linux build | 509 tests passed, no failures, 65 dedicated ignores, strict 1 MiB and protected Project dogfood. Installed grouped clone and independent exact 571-file Project restore. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-46eb0b9). |
| Exact `46eb0b9` hosted provider | [Eight actual RustFS tests](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50551736327/job/155982134208) passed. This is separate from the installed package's local filesystems proof. |
| Exact `46eb0b9` [native portability](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50551736351) | Linux x86-64/ARM64, macOS and Windows passed. [Actual Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50551736351/job/155982133863) ran the grouped packed fresh-clone interruption, reopen, successor Commit and ordinary re-clone. Performance comparisons remain Linux ext4 only. |
| Native atomic artifact export at `7b6f03c` | [Four-platform matrix](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50544736505) and [OCI](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50544736464) passed, including the [actual Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50544736505/job/155960273898) interruption and competing-destination exercises. |
| Native v14 at `5e730c9` | [Four-platform matrix](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50543802633) passed; [actual Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50543802633/job/155957341917) tested pack observation, exact local path export, and workspace page continuation. |
| Exact `a977bce` full Linux gate and private candidate | 506 tests passed, zero failed, 65 dedicated ignores; 1 MiB stack, protected Project dogfood, and installed exact RustFS and ZeroS3 provider proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-a977bce). |
| Exact `b9904bf` full Linux gate and private candidate | 504 tests passed, zero failed, 65 dedicated ignores; 1 MiB stack and protected Project dogfood. Both installed CI artifact shapes match an independently packaged stock build. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-b9904bf). |
| Exact `5e730c9` full Linux gate and private candidate | 501 passed, zero failed, 65 dedicated ignores; strict lint, 1 MiB and protected Project dogfood. Installed RustFS, pack inventory and sparse exact local workspace proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-5e730c9). |
| Exact `d69d06c` full native Linux gate and private full archive | 498 passed, zero failed, 65 dedicated ignores; strict lint, 1 MiB, protected Project dogfood and two installed RustFS push/reconcile/clone proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-d69d06c). |
| Exact `ef76527` full native Linux gate and private full archive | 496 passed, zero failed, 64 dedicated ignores; strict lint, 1 MiB, protected Project dogfood and four independent unpacked CLI proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-ef76527). |
| Exact `ef76527` native matrix 50538035540 | Linux x86-64, Linux ARM64, macOS and Windows passed. [Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50538035540/job/155939282994) ran the atomic export cuts, managed Change Set and workspace inventory. |
| Exact `2bacc25` S3 qualification 50538969397 | [Real RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50538969397/job/155942227327) passed eight provider tests with the shared owned upload payload, including segmented exact readback/reuse. |
| Exact `ef04828` native matrix 50537392491 | Linux x86-64, Linux ARM64, macOS and Windows passed. [Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50537392491/job/155937260282) passed both local Project export process cuts and the late occupied destination case. |
| Exact `8c2763d` OCI 50536990568 | [Real Docker](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50536990568/job/155936013793) passed the named service failure and coherent withdrawal after the one repair attempt; both mixed routes refused after withdrawal. |
| Exact `dd9cfe6` full native Linux gate and private full archive | 492 passed, zero failed, 64 dedicated ignores; strict lint, 1 MiB, protected Project dogfood and four independent unpacked CLI proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-dd9cfe6). |
| Exact `dd9cfe6` native matrix 50535644429 | Linux x86-64, Linux ARM64, macOS and Windows passed. The [actual Windows rerun](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50535644429/job/155931838795) passed the formerly failing packed-clone publication cut. |
| Exact `08fd0d4` full native Linux gate and private full archive | 488 passed, zero failed, 64 dedicated ignores; strict lint, 1 MiB, protected Project dogfood, plus three independent unpacked CLI proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-08fd0d4). |
| Exact `295de28` full native Linux gate and private full archive | 484 passed, zero failed, 64 dedicated ignores; strict lint, 1 MiB, protected Project dogfood, and four independent unpacked CLI proofs. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-295de28). |
| Exact `5684fc7` full native Linux gate and private full archive | 477 passed, zero failed; strict lint, 1 MiB and protected Project dogfood. Installed metadata-only discovery and guarded full restore independently passed; exact hosted RustFS passed. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-5684fc7). |
| Exact `2a9a31a` full native Linux gate and private full archive | 476 passed, zero failed, 63 dedicated ignores; strict lint, 1 MiB stack, protected Project dogfood. Unpacked real keyed JSON merge and six exact split receipts passed. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-2a9a31a). |
| Exact `71018a3` full native Linux gate and private full archive | 474 passed, zero failed, 62 dedicated ignores; strict lint, 1 MiB stack, protected Project dogfood and independent exact 1,728-Snapshot archive restore. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-71018a3). |
| Exact `0b4cc19` full native Linux gate and private full archive | 469 passed; independent 40-receipt task-log suffix check, selected Project S3 and actual Windows local Git mode qualification on their own earlier commits. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-0b4cc19). |
| Exact `38902e1` full native Linux gate and private full archive | 454 passed, zero failed, 57 dedicated ignores; 1 MiB and protected Project dogfood. Extracted binary passed the independent 294-commit Git merge and 35-row preset proof. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-38902e1). |
| `38902e1` native macOS [topology qualification](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50512903168/job/155860929698) | Real ordinary merge and pending-topology verification subprocess-cut tests passed. Both Linux native jobs also passed; Windows topology still refuses. |
| `3087740` [RustFS provider lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50511948747/job/155857970878) and `7d0294d` [native Windows JSON](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50512288732/job/155859032655) | All six real provider tests passed, including standalone resume. Actual Windows ran keyed JSON resolution and all four native platforms passed that checkpoint. |
| Exact `62cf38e` clean combined Linux and private Linux x86-64 package | 445 passed, 0 failed, 56 dedicated ignores; strict all-feature lint and 1 MiB main stack. Extracted protected Project and reversible native topology over a 322-commit Git fixture; v16/v17 boundaries passed. [Archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-62cf38e). |
| `264dab3` real S3 50509511202 and native matrix 50509511297 | Both passed exact source after duplicate large staging changes. Independent local 22.98 MB real artifact holdout improved repeated staging, with identical receipts and old-style verification refusal. |
| `416eb95` hosted OCI 50507966861; `2678771` native matrix 50507700566 | Exact materialization and ordinary staging lanes passed. [Native Windows](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50507700566/job/155844825851) ran the opt-in scoped removals CLI and index race gates. |
| Exact `c331ea2` clean full Linux and private Linux x86-64 package | 436 passed, no failures, 56 dedicated ignores, strict Clippy, formatting and 1 MiB stack. Extracted Project/round-trip and actual v16 compatibility fences passed. [Earlier archive digest](LOCAL_PACKAGE.md#earlier-private-full-build-c331ea2). |
| `79a45a4` [real RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50505855001/job/155839116855) | Exact hosted provider lane passed. Separate local real 32,768-path Project verified every selected byte in six complete groups. |
| `f7a2a29` [native portability](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50505602398) | Both Linux architectures, macOS and Windows passed; actual macOS job 155838327248 ran structural process cuts. Windows remains ordinary-file only. |
| `d0dad3a` hosted CI 50504594052, signing 50504594064 and OCI 50504594027 | Exact all three lanes passed for cache diagnostics. Separate `54dcf7e` real Docker verified mixed runtime promotion, failed candidate, and restart rollback. |
| `fc4458c` clean full local, CI 50492971509 and RustFS 50492971562 | 406 passed, 0 failed, 53 dedicated ignores; 1 MiB and integrated protected workflow. Fresh packed restore cut tests, exact old v16 refusal, and ordinary existing routes verified on their own lanes. Portability 50492971610 passed on all four hosts; native Windows 155799507908 directly ran fresh packed history and actual publication cuts. |
| `11ee43a` portability 50492697723 | All four native hosts passed. Native Windows job 155798647607 ran actual multi-path JSON resolution, stale-choice refusal and interrupted SQLite batch recovery. |
| `5a7b3f7` CI 50492430310 and portability 50492430308 | Default and all four native hosts passed the exact same-file Change composition line. |
| `b516b76` CI 50492137872 and portability 50492137862 | Default and all four native hosts passed compact native patches. |
| `ba0e8f6` clean full local | 397 passed, 0 failed, 53 dedicated ignores. Includes native patch preimage/checksum/rename tests and actual SQLite cut-and-retry; 1 MiB stack and protected Project CI/watch/rollout/thin restore. |
| `000316f` CI 50491006436, RustFS 50491006487, portability 50491006523 | Exact ordinary CI, four native hosts and real S3-compatible provider all passed following replay Tree reuse. |
| Exact private `000316f` Linux x86-64 full archive | 9,597,932 bytes; SHA-256 `a17624c00c80dc6221553baa50959a34076ec414b515ec378deb9f5844889eea`. Verified extracted member hashes, protected Project proof and v16 rebase verification; known older v15 executable refused v16 without opening it for use. |
| `61b4433` clean full local and portability 50489961135 | 390 Linux passes with 53 dedicated ignores; actual Windows linear rebase, wrong-choice refusal and real process recovery cuts in native job 155790221285; all four hosts passed. |
| `644c341` native ZIP 50488365907 | Actual macOS/Windows archives passed manifest, unpacked checkout and deep clone. No artifact uploaded or released. |
| `8025f43` clean full local | 382 passed, 0 failed, 52 dedicated ignores; 1 MiB stack, exact Project CI/watch, coherent rollout and thin restore. Same exact source as the milestone archive. |
| `8025f43` real Docker 50486323828 | 12 OCI, 2 Dev, 2 Backend passed; the bounded historical probe treated the reserved container exit as inconclusive and did not retry it. |
| `8025f43` portability 50486323827 | Linux x86-64/ARM64, macOS and Windows passed. Actual native Windows ran static CLI completion, refused unsupported historical probe execution without creating runtime state, and passed offline signed capsule restore. |
| Exact private `8025f43` Linux x86-64 full archive | 9,533,591 bytes; SHA-256 `8a7a7251047f28edf6ddcf945c2ebf4ecfdc817c66f6ad9f77794d62c2875e18`. Its extracted binary verified the manifest, passed the protected workflow, and generated Bash/Zsh completion with valid syntax. |
| `6cdde17` portability 50485446990 and S3 50485447029 | Four native platforms and real RustFS passed with the bounded private Project restore path. |
| `f287a48` full local | 376 passed, 0 failed, 52 dedicated ignores; 1 MiB CLI stack and protected Project CI/watch, exact rollout and thin restore. |
| `f287a48` portability 50483814162 | Linux x86-64/ARM64, macOS and Windows passed. Native Windows directly exercised writable workspace relocation cuts and compact/late-corruption Project restore. |
| `4185fac` real Docker 50484187334 | Pre-start policy read-back, isolated/focused native provider tasks, real cancellation/interruption, Compose and backend; 12 OCI, 2 Dev and 2 Backend passed. Linux loopback provider only. |
| `57a4bc1` RustFS 50482852143 | Six real-provider cases, including a verified selected segmented Blob and a tiny sparse export without the large sibling payload. Not AWS/WAN qualification. |
| `19b5ee1` signing 50483658520 | Exact hosted signing lane passed; portable local capsules do not imply public key trust. |
| Exact private `f287a48` Linux x86-64 full archive | Extracted executable passed protected dogfood and separately moved an independent workspace, then restored compact full and thin backups with originals offline. |
| `c02e792` build-path policy | Two independent clean builds of `f287a48` yielded byte-identical Linux x86-64 full archives on the same host and toolchain. Both binaries passed extracted-package verification. |

The latest ordinary Windows operations include journaled regular-file
transitions, merge/replay/reversal and clean staged removal; provider
execution and special worktree modes have separate boundaries. Sparse
remote export is a verified fresh subset, not a lazy remote checkout.
Advisory pack scans cannot authorize removal. Guarded maintenance can
retire proven duplicate loose copies or quarantine wholly superseded
packs; it does not delete unreachable objects. Local services remain loopback by default. Public release,
tagging, final submission and broader distribution remain owner-controlled.

## Historical checkpoints

The notes below describe the exact earlier revisions at the time tested.
Their narrower platform and feature limitations are historical, not a
substitute for the current evidence above.

Run the locked default test suite and integrated local workflow with `bash scripts/qualify-local.sh` (Unix, Rust 1.85.1, Bash, Python 3, curl). Pass `--full` to compile all optional features and run their local, non-provider tests in the same command. Real Docker and RustFS checks remain separate. The workflow exercises a local Git handoff, two repositories, exact Project Snapshot inputs despite dirty working bytes, static and coherent Project routes, and a deep restore after moving both source repositories away.

| Evidence | Observed scope |
| --- | --- |
| Hosted portability 50426556512, `3251377` | Linux x86_64/ARM64, macOS and Windows at the clean cherry-pick checkpoint. Windows qualifies read-only replay preview and its other supported core operations, not writable Unix checkout/replay. |
| Hosted real Docker 50423215251, `1447d39` | Pinned OCI execution, isolation profile, actual cancellation/interruption, exact cached output signing, Compose and single-service backend. Docker was absent on the development computer; this was a separate hosted runner. |
| Hosted RustFS 50427060741, `3483831` | Native repository/Project transfer, exact conditional writes, multi-batch push/fetch, and independent native clone/restore. This is a real loopback provider fixture, not an AWS or WAN qualification. |
| Hosted fast CI 50424631043, `0c015be` | The one-command default path completed on a clean hosted checkout, without cancelling independent jobs. |

No public release or submission has been made. The later hosted jobs qualify their own exact commits, not future code. Local `deploy` and `project rollout` are loopback-only. The static multi-service generation path does not imply coordinated dynamic backend rollout. Raw Blob packs are opt-in interchange with no live catalog or reclamation. Sparse export is a fresh subset, not a live sparse checkout. In-place rebase, interactive cherry-pick conflict recovery, production remote partial replication, and final release packaging are still open.

The later combined checkpoint `e844957` passed 154 local all-feature tests, strict lint and format, and the default one-command workflow. Its newer hosted matrix (50427916886) passed Linux and macOS but failed Windows compilation because the CAS-only tree builder unnecessarily had a Unix guard. The follow-up makes that helper portable without enabling writable checkout on Windows. Its new matrix, not the earlier run, must verify offline stack replay there.

The first recheck (50428279944) got past the tree-builder error but caught an unnecessary Unix guard on common journal SQL imports. The next patch restores those imports everywhere. It does not make worktree replay writable on Windows; it allows the shared metadata journal and offline stack path to compile there.

Recheck 50428503172 passed all four hosted platforms at `394fd8c`, including the Windows offline replay-stack test. This does not enable writable Windows cherry-pick. Anchored worktree status then passed fast CI at `8dc0428` (50428750180).

Clean committed source 7345a52 passed 163 Linux all-feature tests (19 separately gated or measurement-only ignores), strict all-feature Clippy, formatting, and the default one-command dogfood. At 87b1a0b the expanded dogfood independently passed against the extracted Linux executable: two coordinated revisions, protection against absent and unrelated Run evidence, exact publication, two static services, and verified restore. The packaged proof is local, not a public release.

The exact b7bcad1 clean-source full gate passed 170 Linux tests, strict Clippy, format and the integrated dogfood; 19 tests belong to separate provider/measurement lanes. The Git handoff in dogfood round-trips one exact historical app revision independently of its dirty worktree. Guarded Run startup 8e13f29 separately passed the native test matrix on Linux x86_64/ARM64, Windows and macOS; writable prelaunch recovery is Unix only.

The clean shallow Git clone of exact a810c74 passed 173 Linux all-feature tests, strict lint, format and the full one-command integration. Twenty tests remain separate provider/measurement lanes. Hosted Docker 50435830806 independently passed the coherent Project fixture: failure of one replacement left both prior services live, then both advanced together, survived supervisor restart, and rolled back. This is verified only on Linux with a preloaded digest-pinned provider. Windows, macOS and both Linux architectures passed v15 receipt portability at 6a66778 (50435784696); writable replay remains Unix only.

Exact 6138a0f hosted OCI 50437534068 passed local Docker Project follow, isolated single-service recovery in a coherent group, promotion after a failed candidate and rollback across restart. The missing-image control verified the prior private artifact set stayed unchanged. This is a loopback Linux provider fixture, not public hosting.

Clean remote 6138a0f passed 176 all-feature Linux tests (20 dedicated ignores), strict lint and format, and the one-command full integration. It locally includes exact Project rollout follow and protection against a manual rollback being immediately superseded.

The exact d65e544 clean full gate passed 225 Linux tests (40 separate provider/measurement ignores), lint and the integrated workflow. Hosted Linux x86-64/ARM64 and macOS passed 50448744584, but the Windows process failed before pack parsing with its default stack. A Linux debug build reproduced the failure at 1 MiB even for `--version` and help, with no pack input. The fix keeps command names, arguments, and help unchanged while dividing Clap's large generated builder into three flattened groups. The local gate now checks nested help plus an actual compact-pack operation under a 1 MiB main stack. No Windows test, assertion, stack setting, or format rule was removed.

Exact parser fix db9ab6c passed the original four-platform matrix (50449421925): Windows, macOS, Linux x86-64, and Linux ARM64. It also passed default one-command CI 50449421975; the low-stack test was added without changing release linker settings or disabling tests.

H12 exact candidate `0b4d8ae`: 242 clean Linux all-feature tests, 0 failures, 40 dedicated lanes/measurements excluded from the primary run, strict lint/format, 1 MiB CLI smoke and the entire protected Project dogfood. Hosted fast CI 50452092798 and four-platform portability 50452092821 passed. The private full Linux x86-64 candidate produced from that exact source independently repeated the demo after unpacking. The preceding import checkpoint `fb8952b` also passed the native S3 workflow (50451432420).
