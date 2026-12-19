# Prove a backup before relying on it

```sh
ravel --json bundle verify repository.ravel --scratch /path/with/space
ravel --json project verify-bundle project.ravel --scratch /path/with/space
```

Both commands use the normal restore logic in a fresh, disposable workspace. Repository verification opens the resulting native repository and streams all reachable bytes. Project verification checks the selected exact Snapshot ancestry, every bound repository and pinned tree, every durable retention row, and all reachable bytes. The archive is never changed; successful verification leaves no workspace or published ref. A normal error also cleans scratch. If the process is killed, remove the abandoned temporary directory after confirming no check is running.

Scratch needs enough free space for the restored objects and metadata. Use a pre-existing `--scratch` parent on a suitable filesystem; otherwise the system temp directory is used. An incremental bundle cannot stand alone. Supply a full base and exact ordered increments with `ravel --json bundle verify first.delta --base full.ravel --then second.delta --scratch /path/with/space`. Each step must advertise the previous exact commit as its own base. Ravel checks the chain in a disposable repository, never in your working copy. These commands do not perform a cryptographic signer trust decision or prove the original worktree was included.

A complete named-ref Project backup is created with `project bundle-refs` and checked with `project verify-bundle-refs`. Its restore drill reopens the recovered Project, compares every ref name and exact tip, and verifies the union of their native closure and retention rows in disposable scratch. Use `project restore-refs` to retain that archive's original ref names.

Project thin increments can first be expanded with `project expand-bundle BASE DELTA --into FULL` and then independently checked with `project verify-bundle-refs FULL`. Expansion proves the exact target file, not its authority or native retention on its own. Keep the exact base archive alongside each increment.

To rehearse the same thin recovery without staging a full reconstructed archive, use `project verify-bundle-refs DELTA --base BASE`. The dry-run checks the complete stream and every installed ref and retention row, then removes disposable state. Actual recovery uses `project restore-refs DELTA --base BASE --into NEW_DIRECTORY`; neither command changes the inputs.
