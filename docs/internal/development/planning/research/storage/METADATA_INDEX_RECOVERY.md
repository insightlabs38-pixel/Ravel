# Reconstructing a missing grouped metadata index in disposable clones

A grouped file's native data records are self-framed. The lab copied
that exact data section, omitted the trailing index and rebuilt a
new file. It checked the existing declared count and extent, decoded
each bounded native record, verified canonical bytes and derived each
unchanged logical ID using the normal identity function. It required
types, strict ID ordering and an exact data extent before emitting a
candidate. It then reread the reconstructed rows using the production
typed reader. It never changed the source file or an existing owner.

| Owner fixture | Rebuilt metadata rows | Deep retained native objects | Rebuilt file |
| --- | ---: | ---: | ---: |
| Real Ravel, 355 commits | 2,400 | 4,807 | 2,764,311 B |
| Same pack with a later ordinary loose Commit and new file | 2,400 | 4,810 | 2,764,311 B |
| Real ripgrep ancestry plus portable working tip | 860 | 1,430 | 454,334 B |

All three reconstructed files exactly matched the original complete
native bytes, including the new index. Fresh disposable copies refused
to open without the declared file and verified exactly the original
retained closure after installing the recovered candidate. A truncated
data extent never created a candidate. The separate wrong-owner control
used a structurally valid ripgrep pack and matching physical declaration
in a copy with Ravel's original refs; native deep verification still
refused the missing Ravel Commit. Both unmodified originals independently
verified again. Physical layout validity does not prove ownership,
closure completeness or permission to replace data.

This is a research fixture, not a live repair or recovery command.
The supported independent recovery remains ordinary exact native
bundle/restore into a new directory. Only revisit a product recovery
route with a coherent captured database, all recorded roots, later
loose objects, exact Blob access, explicit fresh publication, and
known old-reader behavior.

[Exact replayable lab](METADATA_INDEX_RECOVERY_LAB.patch) ·
[Three reconstruction receipts](METADATA_INDEX_RECOVERY_LAB.csv) ·
[Wrong-owner refusal](METADATA_INDEX_RECOVERY_WRONG_OWNER.json).
Base `3f3a067aa8189244e6fa045f10ea1859856f09c3d597a6beb013384d768855ba`
(the same native runtime as private build `46eb0b9`). After applying
the patch, run
`bash scripts/grouped-metadata-index-holdout.sh RAVEL RAVEL_GIT RIPGREP_GIT EXT4_SCRATCH`;
append `wrong-owner` for the independent exact executable check.
