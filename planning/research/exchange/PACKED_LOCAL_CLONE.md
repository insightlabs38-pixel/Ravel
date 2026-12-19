# Verified packed filesystem clone

The initial model assembled an owned, private native archive and
packed restore using the same exact filesystem ref. On a real
355-commit Ravel source history (4,807 native objects), six alternating
ext4 pairs reduced retained allocated metadata from 58,789,888 to
24,920,064 bytes. The stitched composition also used a 3,856,095-byte
temporary archive. The model median wall changed 7.98→6.09 seconds,
five of six faster; it is an independent feasibility run, not directly
comparable across acquisitions. A tiny clone used more bytes and CPU.

The production-shaped candidate removes the temporary archive and feeds
each selected Blob from its verified loose or packed source directly
into the catalog's private wire stage. Metadata durability, full native
closure comparison, schema fence and atomic checkout publication are
retained. An existing repository or pool is never converted.

In a separate six-pair acquisition on the same real history, the serial
direct implementation retained the same 24,920,064 bytes with no full
intermediate archive. It used 1.324 versus 1.545 process CPU seconds
(five of six wins); median wall was mixed at 5.31 versus 4.87 seconds
(three of six wins). Tiny clones were slower and larger, which is why
the option is explicit and their normal default stays unchanged.

Independent validation checked every working file's bytes and executable
bit, every retained native object count and exact tip, and the unchanged
transfer receipt. The exact v16 `000316f` CLI refused both read and write
operations on the fenced receiver before touching its database. Native
process cuts before catalog commit, verification, READY and final
directory publication left the destination absent; retry succeeded
from a source with packed-only Blobs.

Reproduce with `python3 scripts/packed-local-clone-holdout.py RAVEL SOURCE SCRATCH PIN --direct --legacy OLD_RAVEL --pairs 6`.
The corpus pin is `71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9`.
For the stitched composition, omit `--direct`. For the additional serial
control supply `--serial-packed SERIAL_BINARY`; the runner rotates the
orders of all three modes.

[Stitched model pairs](PACKED_LOCAL_CLONE_MODEL_EXT4.csv) and
[serial direct pairs](PACKED_LOCAL_CLONE_SERIAL_EXT4.csv).
Serial source stamp `6cae0ac3b444ec4dcf00fff11e382ff0b82adb352a7415a50c5c7023d77df4db`
and optimized executable SHA-256
`3a8b0c09937f16c07ef3c8a2f24789ac29d64ebb7c896c89fe79db4564ee9764`.

## Admitted: parallel metadata, one checked Blob stream

The final path runs the existing bounded shard workers for Commit and
Tree records and writes all selected Blobs to one ordered private pack.
In a quiet three-arm acquisition with all six order permutations, the
parallel packed layout improved real-history wall time in all six
comparisons against both ordinary and serial packed clones. The
ordinary/serial/parallel medians were **4.260 / 4.003 / 2.298 s**.
Process CPU was **1.439 / 1.208 / 1.347 s**, so the faster packed
wall path trades some CPU against serial packing. It retains the
same 24,920,064 bytes of allocated repository metadata instead of
58,789,888 bytes for ordinary cloning.

On the tiny control, ordinary stayed faster (18.77 vs 25.76 ms)
and smaller (126,976 vs 196,608 bytes). Ordinary cloning remains the
default. These are warm local ext4 results for a named history, not
a network clone, cold-disk or power-loss claim. All 36 timed results
matched the exact transfer, native closure and checkout receipts.

[Three-arm data](PACKED_LOCAL_CLONE_PARALLEL_EXT4.csv). Parallel source
stamp `f0259b552c9123ca2fedec5958df3c5274149be5240bdc6f931cad410d1dd939`;
optimized executable SHA-256
`815072de440f2a3e461dd9e86f8a6cb351bd7b24cd360a80a8ad80352ac97155`.
