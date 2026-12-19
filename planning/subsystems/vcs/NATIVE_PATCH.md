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
