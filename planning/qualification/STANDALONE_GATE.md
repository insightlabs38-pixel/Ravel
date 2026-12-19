# Standalone gate

Verification command (Rust 1.85.1): `cargo test --locked --workspace`.

The `clean_standalone_workflow_with_exchange_and_exact_snapshot` fixture exercises one separate-process Unix CLI workflow through repository creation, staging and commits, branch/switch, diff, three-way merge, log/show, operation receipt inspection, deep verification, bare Git export/reimport, and safe materialization from the imported commit. Separate tests cover conflict choice, dirty-path refusal, undo/redo, and real process interruption. They are part of the same command. The independent Git fixture uses an installed Git when available; the native round-trip fixture runs with an empty PATH.

Git exchange scope: see [Git exchange](../subsystems/exchange/GIT_EXCHANGE.md). Native switch/merge application and undo/redo are currently qualified only on Unix. Windows supports metadata-only switching, merge preview and the portable native subset; it does not rewrite diverged workspace files. Materialization uses a new directory, rejects unsupported modes and colliding names, and never changes the source workspace. A failed materialization is marked incomplete rather than silently accepted.

The gate is not a release or a claim that every planned VCS feature exists. Long-tail patch application, rebase/cherry-pick, automatic conflict markers, nonportable path checkout, destructive reclamation, and remote bridging are outside this checkpoint.

Verified from fresh source checkout at `f9f0950221c513beafbc561ce137d016437fec560d8cb0d9ee3600b509eeb9e5`: 73 Linux x86-64 tests passed, strict Clippy and rustfmt passed, clean checkout preserved. The updated hosted four-platform run is independent from this local gate.

Hosted matrix 50411296633: Ubuntu x86-64, macOS and Windows passed; Ubuntu ARM64 failed the raw lock fixture on immediate reacquisition. The test now invokes explicit unlock, matching production, before dropping its descriptor. Process-exit recovery cut tests remain unchanged. The follow-up portability run is separate.

Rerun 50411782133 verified the lock-fixture correction at `bf0cb90d25c4d05911db7a70f657594cfbc9d2ec18ea14a6d73da6d38afe4f25`: all four hosted jobs passed (Ubuntu x86-64, Ubuntu ARM64, macOS, Windows).
