# Guarded branch rename

`ravel branch-rename OLD NEW --expect EXACT_TIP` verifies the source closure and renames the exact branch without overwriting a destination, changing its tree, or rewriting working files. There is no force mode. The active/default name follows the branch if it was renamed, and existing stage entries are preserved. A differently updated tip or overlapping pending workspace operation is refused.

The ref name, active/default metadata and operation receipt change in one transaction. `op show` records the prior name in `from_branch` with unchanged before/after commit IDs. Existing history is not relabelled; use the prior name to inspect events recorded under that name. The default metadata shown by a separately cached library handle updates on reopen.
