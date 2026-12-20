# Packed Git export preflight: hold

Tested on the packed export at `2984022`. The candidate verifies graph shape and
lengths in preflight, deferring full Blob verification to the existing packed
writer. The independent completed-pack check is unchanged. A local altered-Blob
test confirmed that the candidate refused publication and cleaned its destination.

Four rotating pairs used Ravel's packed SHA-256 history (9,488 objects) and QOI's
SHA-1 history with a 76.9 MB binary (937 objects). Every packed result retained
byte-identical pack and index files, the exact Git tip, and passed strict full
`git fsck`. Median Linux wall time went from 26.09 to 27.24 s for the packed history
(slower in 3/4 pairs) and from 11.13 to 12.60 s for the binary (slower in 4/4).
These unoptimized-build results do not justify removing the early verification.

Keep the existing exporter. The supplied patch can be applied in an isolated
checkout of `2984022`; the checker test is separate from the paired measurements.
Run `python3 scripts/packed-export-verification-holdout.py --help` for the two
binary paths, Git history pins, binary asset and approved scratch arguments.
See the adjacent JSONL for each measured pair.
