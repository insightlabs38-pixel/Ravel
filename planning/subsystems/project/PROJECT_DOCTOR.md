# Diagnose a published Project Snapshot

```sh
ravel --json project doctor main
ravel --json project doctor SNAPSHOT_ID --deep
```

The command follows one selected published Snapshot ancestry. It checks exact Snapshot identities, local bindings, each native commit/tree pairing and the durable retention row for every referenced pin. It groups repeated commits by repository before checking native closure. The default validates Blob envelopes; `--deep` reads and verifies Blob contents. Counts are per logical repository, not unique physical objects across shared pools.

No working-copy changes, state repairs, CI, or service operations are performed. A successful result covers the selected ancestry, not unrelated Project refs or pending proposals. For a failed restored ancestry, use a separately verified archive or restore the expected binding; do not rebind to a different repository solely to make the check pass.

Use `ravel project doctor --all-refs --deep` to verify the union of all published Project ref histories. Shared Snapshots and native objects within each logical repository are checked once. The report names every exact tip and distinguishes deep verification from envelope-only checks. Like named-ref backups, this fails rather than silently truncating beyond its bounded ref, Snapshot, pin or object budgets. It does not create refs or change retention. A defect reachable only from a side ref can pass `doctor main --deep` and still fail the all-ref check.

Retention checks read the exact SQLite commit/tree byte slices in place and encode canonical UUIDs on the stack. Eight optimized pairs over 32,768 real pin receipts reduced the warm verifier median from 32.54 to 28.84 ms; the 128-row control was near parity (0.311 vs 0.305 ms per pass, 50 passes per measured pair). Both modes reject a missing receipt and a same-size incorrect tree. This measures the native pin-row check, not full Project verification. See `../../research/project/PROJECT_PIN_RESULTS.csv`.
