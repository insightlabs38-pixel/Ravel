# Prove a backup before relying on it

```sh
ravel --json bundle verify repository.ravel --scratch /path/with/space
ravel --json project verify-bundle project.ravel --scratch /path/with/space
```

Both commands use the normal restore logic in a fresh, disposable workspace. Repository verification opens the resulting native repository and streams all reachable bytes. Project verification checks the selected exact Snapshot ancestry, every bound repository and pinned tree, every durable retention row, and all reachable bytes. The archive is never changed; successful verification leaves no workspace or published ref. A normal error also cleans scratch. If the process is killed, remove the abandoned temporary directory after confirming no check is running.

Scratch needs enough free space for the restored objects and metadata. Use a pre-existing `--scratch` parent on a suitable filesystem; otherwise the system temp directory is used. An incremental bundle cannot stand alone. Supply a full base and exact ordered increments with `ravel --json bundle verify first.delta --base full.ravel --then second.delta --scratch /path/with/space`. Each step must advertise the previous exact commit as its own base. Ravel checks the chain in a disposable repository, never in your working copy. These commands do not perform a cryptographic signer trust decision or prove the original worktree was included.
