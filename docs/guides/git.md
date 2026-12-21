# Git interoperability

The local adapter reads selected SHA-1 and SHA-256 histories without
running source hooks or implicitly fetching missing objects. Use
`ravel git check SOURCE` for a disposable verified import and reverse
export, or import to a fresh destination and verify it natively:

```sh
ravel git import /path/to/git-repo --into native
ravel --at native verify --deep
ravel --at native git export --into git-again
git -C git-again fsck --full --strict
```

Match the source format with `git export --algorithm sha256` when
required. Explicit options preserve qualifying Git signatures, encodings,
submodule pins, and other metadata. Preservation does not establish
signature trust. A faithful-history import need not create a working tree.
Some modes possible in Git cannot be used as writable checkouts on every
host. Use the specific supported link and platform profile rather than
treating stored history as proof of writable checkout support.

An ordinary local import refuses shallow or partial histories it cannot
complete. There are explicit offline donor routes. The adapter will not
follow remote URLs, unapproved alternates, or submodule locations named by
the source. Linked worktree and reftable qualification is separate from
the common files-ref cases. Large Blobs can use a caller-approved
streaming budget rather than requiring a larger unbounded buffer.

`ravel project git-handoff SNAPSHOT --expect ID --into NEW_DIRECTORY`
produces one independently usable packed bare Git repository per selected
component. Use `--component-format NAME=sha256` for a mixed set. Do not
replace the Snapshot with a moving branch if you intend to hand off a
specific result. Retain the printed receipt ID separately.
`ravel project git-adopt HANDOFF --expect-receipt ID --name NAME
--into NEW_PROJECT` can re-import those exact histories as fresh owners
and a fresh native Snapshot. It does not confer the original Project's
approval, Runs, or rollout state.

See the [local exchange scope and receipts](../internal/development/planning/subsystems/exchange/GIT_EXCHANGE.md).

When a checked fresh link checkout is supported on Linux or macOS,
worktree `status` and `diff` observe the literal link target without
opening the target file. A changed target is different from a new
ordinary file with the same text. On Linux and macOS, native branch switches also journal checked link
creation, removal, and retargeting. The destination must remain inside
the checkout; a later local edit is not overwritten during recovery.
Windows does not support these in-place link transitions.
