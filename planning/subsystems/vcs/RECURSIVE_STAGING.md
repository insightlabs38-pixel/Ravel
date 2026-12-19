# Explicit recursive staging

```sh
ravel add --recursive src assets
ravel add --recursive .
ravel add path/to/one/file
```

Directory scopes are literal repository-root-relative paths. A sole explicit
`.` selects the root; it cannot be combined with another scope. Overlapping
scopes are deduplicated. Discovery skips Ravel/Git metadata and untracked
entries ignored by the bounded root `.ravelignore`. Already tracked and staged
files still follow their ordinary capture rules inside ignored directories.
An explicitly staged removal is not silently undone, and missing worktree
files do not stage deletions. Use explicit `add PATH` to restage a file and
`rm --cached PATH` to stop tracking it without changing the working tree.

Regular files are opened without following symlinks through their parent
directories or at the leaf. Unexpected special files refuse the batch; no
partial selection reaches the staged index. Discovery is bounded by 32 named
scopes, 262,144 entries, 32 MiB of observed path bytes, and the existing path
depth/length policy. A batch installs captured bytes in one index transaction
only if the branch, its tip, and the scanned index generation are still exact.
This is not a simultaneous filesystem snapshot: working files can change
after their immutable bytes have been staged. An abandoned capture may leave
unreferenced immutable objects, not staged rows or deleted files.
