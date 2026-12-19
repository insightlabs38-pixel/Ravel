# Diagnose a published Project Snapshot

```sh
ravel --json project doctor main
ravel --json project doctor SNAPSHOT_ID --deep
```

The command follows one selected published Snapshot ancestry. It checks exact Snapshot identities, local bindings, each native commit/tree pairing and the durable retention row for every referenced pin. It groups repeated commits by repository before checking native closure. The default validates Blob envelopes; `--deep` reads and verifies Blob contents. Counts are per logical repository, not unique physical objects across shared pools.

No working-copy changes, state repairs, CI, or service operations are performed. A successful result covers the selected ancestry, not unrelated Project refs or pending proposals. For a failed restored ancestry, use a separately verified archive or restore the expected binding; do not rebind to a different repository solely to make the check pass.
