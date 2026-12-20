# Compare pinned Project workspaces

`ravel project workspace compare FROM TO [--patch | --layout-only]`
looks up both named workspace pins in one Project catalog transaction.
It compares published identities, not the current files, staged contents
or component heads of either writable checkout. The receipt separates
changed Project configuration, exact native pins, and the mounted file
diff. Matching component bytes do not imply matching Project layouts or
Snapshot histories. The operation does not open or repin a workspace.

Use `--layout-only` when independent repository bindings are offline or
the question is about membership, mounts, dependencies or exact pins.
It neither opens component storage nor emits a file receipt. Normal
comparison uses the existing exact Snapshot diff and reports unavailable
required historical objects instead of substituting current files.

The native fixture verified a dependency-only change with identical
component pins, then one exact content change while staged and unstaged
bytes remained untouched. A separate imported 242-commit Ravel history
used two independently provisioned writable checkouts and a second
repository. The output matched the exact Snapshot diff, reported a
config component's mount move separately from the app's Commit update,
and still produced identical layout facts after both native sources went
offline. Neither checkout was switched or edited by comparison.
[Real command receipt](../../qualification/WORKSPACE_COMPARE_REAL_PROOF.json).
Reproduce with
`python3 scripts/project-compare-workspaces-dogfood.py RAVEL RAVEL_GIT EXT4_SCRATCH`.
