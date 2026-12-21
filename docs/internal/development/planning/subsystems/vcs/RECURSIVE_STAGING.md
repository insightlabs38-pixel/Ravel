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

### Explicit scoped removals

`ravel add --recursive --include-deletions PATH` also stages missing
committed regular files beneath the named directories (or `.` for the
whole repository). Additions and removals use one guarded index
transaction. Git-style file moves can therefore be staged without two
independent writes to the index. The ordinary recursive command never
infers deletions and keeps its existing receipts.

The opt-in command checks physical absence through no-follow directory
opens; an omitted discovery entry is not enough. Inaccessible, linked or wrong-kind paths fail closed. A tracked spelling
that was not discovered but still resolves is not treated as missing. A physically
missing named directory is accepted only when it contains committed
descendants. Prior explicit removals and staged-only snapshots are kept;
files outside scope and ignored untracked files are not consumed.
Neither command writes or removes a worktree file.

The Linux real-history fixture imported 313 Git commits, staged four exact
file moves and five additional removals, and materialized identical bytes
and modes for the resulting scope. A physically missing out-of-scope
tracked file remained in the new commit exactly. Scoped refusal tests cover
a missing typo, a link replacing a known directory, and a path reappearing
before index publication. Reproduce with
`python3 scripts/stage-scoped-move-dogfood.py RAVEL SOURCE_GIT EXT4_SCRATCH SOURCE_COMMIT`.
