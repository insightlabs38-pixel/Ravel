# Qualification map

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
