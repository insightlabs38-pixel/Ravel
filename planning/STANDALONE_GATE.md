# Standalone gate

Verification command (Rust 1.85.1): `cargo test --locked --workspace`.

The `clean_standalone_workflow_with_exchange_and_exact_snapshot` fixture exercises one separate-process Unix CLI workflow through repository creation, staging and commits, branch/switch, diff, three-way merge, log/show, operation receipt inspection, deep verification, bare Git export/reimport, and safe materialization from the imported commit. Separate tests cover conflict choice, dirty-path refusal, undo/redo, and real process interruption. They are part of the same command. The independent Git fixture uses an installed Git when available; the native round-trip fixture runs with an empty PATH.

Git exchange scope: see [Git exchange](GIT_EXCHANGE.md). Native switch/merge application and undo/redo are currently qualified only on Unix. Windows supports metadata-only switching, merge preview and the portable native subset; it does not rewrite diverged workspace files. Materialization uses a new directory, rejects unsupported modes and colliding names, and never changes the source workspace. A failed materialization is marked incomplete rather than silently accepted.

The gate is not a release or a claim that every planned VCS feature exists. Long-tail patch application, rebase/cherry-pick, automatic conflict markers, nonportable path checkout, destructive reclamation, and remote bridging are outside this checkpoint.
