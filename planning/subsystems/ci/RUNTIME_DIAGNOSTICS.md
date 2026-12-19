# Read-only local runtime diagnosis

Use `ravel doctor --runtime` inside a repository or `ravel project doctor --runtime` inside a Project. Ordinary `doctor --deep` still verifies the native graph and Blob bytes. Runtime diagnosis instead inspects a bounded, coherent SQLite snapshot of recorded Run counts and local deployment/rollout state.

It distinguishes a stopped deployment from a pending change, a failed candidate with a previous generation last recorded serving, and a pointer to a missing or incorrectly owned generation. A historical serving record is not proof that a supervisor is running or that a port is responding. The command opens no provider, binds or contacts no sockets, and changes no records. No runtime is created when none exists. If there are more than 100,000 Run rows, the report identifies its bounded sample instead of claiming complete lifetime totals.

## Consistent recent Run receipts

`ravel --json pipeline list --limit 100` now reads the selected Run IDs,
states, ordered attempts and cache/replay evidence in one SQLite read
transaction. A concurrent writer cannot make one response combine a list
of IDs from one database state with attempt receipts from a later state.
The ordering, limits, JSON shape, and exact single-Run receipts are unchanged.
This is read-only and does not grant execution or rollout authority.

On an actual local store of 108 trusted-host Runs with a three-task DAG,
failed Runs, and verified cache replays, 80 alternating CLI results matched
exactly. Median listing time was **10.56→6.18 ms** for 20 rows and
**21.69→7.85 ms** for 100 rows; all ten pairs improved at both sizes.
Zero and one row were variable. An independent concurrent-write test
observed the old state in its existing read transaction and the new state
in the next listing.

[Raw rows](../../research/ci/RECENT_RUN_LIST_RESULTS.csv). Run
`python3 scripts/runtime-run-list-holdout.py OLD NEW EXT4_SCRATCH`.
Linux binary SHA-256: `e38e9cfd53eda424cdb8f000eff36cb1545cffe51fc3812fe28b35cbad61b753`
and `464d4f1952432f6d854250b57d1107fb5f1d47ef4813fe3477c67131bec7414a`.
