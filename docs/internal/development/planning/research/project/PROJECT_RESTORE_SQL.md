# Held Project restore metadata reuse

Both attempts kept the complete typed Snapshot, pin, ref and repository
verification. The first reused fixed SQLite queries and UUID buffers during
private install. The second also cached one verified, exact Manifest
instance while still checking each row's pins, parent and both identities.
The cache did not accept a different Manifest object with the same claimed
identity. Neither changes current native restore.

Each comparison used eight alternating pairs at two sizes on a real
ripgrep Git-derived Project with independent native components. The V2 long
fixture used 768 Snapshots and changed the historical manifest. All 128
restore receipts matched and the installed refs independently passed deep
verification. The quiet tmpfs repeat cut long median process CPU from
144.57 to 130.32 ms (6/8). The ext4 repeat reversed that result and moved
long median wall time from 0.94 to 1.63 s. Short ext4 cases were variable.
The small memory improvement does not warrant a default change.

Exact base `1564fbfa3bd57e2ae24d46fd9fed7c5ef1889a5bb95b4d49c5025bdc88f0d75f`.
Apply [V2](PROJECT_RESTORE_SQL_V2.patch) there and run
`python3 scripts/project-restore-sql-holdout.py OLD NEW RIPGREP_BARE SCRATCH --multi-manifest`.
The earlier [V1](PROJECT_RESTORE_SQL_V1.patch) and raw
[V1 ext4](PROJECT_RESTORE_SQL_first.csv), [V2 ext4](PROJECT_RESTORE_SQL_v2.csv),
[V2 tmpfs](PROJECT_RESTORE_SQL_v2-quiet.csv), and
[V2 ext4 repeat](PROJECT_RESTORE_SQL_v2-ext4-repeat.csv) are retained.
