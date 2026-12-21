# Native file patches

`ravel patch create --from BASE --to TARGET --into change.ravelpatch [--compact]`
creates a deterministic delta between committed trees. It carries sorted
explicit paths, exact old/new mode and Blob identity, and only the required
new checked bodies. A rename or mode-only edit can reuse a verified exact
preimage body; no duplicate body is sent. Unlike a thin bundle, this does
not carry Commit ancestry, refs, or a repository checkout. The optional
compact transport wraps the identical verified logical bytes in one bounded
Zstd frame, and the receiver checks both encoded and decoded end-of-stream.

`ravel patch stage change.ravelpatch --expect REV [--check]` requires an
exact active tip and an empty index. Every old path/mode/identity must match;
required old bodies, new bodies and the entire file checksum are checked.
The format never matches fuzzy text context, downloads missing inputs,
runs a stored command, or creates a visible working file. `--check` leaves
the destination object pool and index untouched. Real staging copies
verified immutable contents, then publishes every index entry/removal in
one transaction with branch/index compare-and-swap. A rejected update can
leave unreferenced checked objects but cannot leave partial staged entries.

Inspect the index and commit normally. Working files remain exactly as
they were; materialize or restore from the new commit when desired.
The format handles supported ordinary/executable paths and binary content,
not Git's textual patch format or unsupported file/directory transitions.
The transfer checksum is not a signature.

## Real-history byte comparison

The ext4 holdout uses a fixed 242-commit Ravel history. An independently
restored receiver verified all four profiles with the sender removed.
The final Tree identity matched in all eight applications. Patch staging
committed an independent single-parent result, while both exact thin
bundles received the original tip and its intervening history onto an
inactive ref. The source repository UUID differs across reruns, so the
bundle hashes are individual receipts, not invariant fixture hashes.

| First-parent span | Raw patch | Compact patch | Raw thin bundle | Compact thin bundle |
| --- | ---: | ---: | ---: | ---: |
| 2 commits | 186,896 B | 45,058 B | 277,938 B | 54,400 B |
| 16 commits | 1,441,386 B | 340,345 B | 2,073,056 B | 359,138 B |

The lower patch sizes do not represent a faster or smaller full-history
backup. Compression saves roughly 76% versus the same logical patch on this
source-heavy fixture; generic inputs need not compress, so raw remains the
default. No wall or CPU comparison is claimed.
[Reproducer](../../../../../../scripts/native-patch-holdout.py) and
[raw evidence](../../research/exchange/NATIVE_PATCH_EXT4.csv).
