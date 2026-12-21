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

Single-revision `bundle restore` now verifies file and graph data before publishing the fresh repository's ready marker. On Linux, macOS and Windows it builds beside the destination and publishes by a single no-replace directory move. A conflicting empty or populated directory is preserved. Other platforms reserve the final directory up front and refuse to open or initialize an interrupted restore as an ordinary repository. Retry into a new destination; Ravel does not delete the interrupted directory automatically. A forced stop can also leave a privately staged directory on Linux, macOS or Windows, but not a published repository at the requested name before the final move. This is process-cut evidence, not a power-loss claim.

For all published history in a single repository, use `ravel bundle write-refs --into repo.refs.ravel`, `ravel bundle verify-refs repo.refs.ravel --scratch SCRATCH`, and `ravel bundle restore-refs repo.refs.ravel --into NEW_DIRECTORY`. This separate format records one coherent SQLite ref selection, all branches and lightweight/annotated tags, the default and active branch, and their deduplicated native closures. Restore retains the original logical repository UUID but creates a new private physical pool. It does not enroll the clone in an existing shared pool or recreate the working files, staged data, Project enrollment, CI/runtime history, or operation log. Materialize an archived branch separately if working files are needed. Old single-revision bundles remain a different exchange format.


The same final-directory move covers exact named-ref archive restore and
selected Project-component repository recovery. It is performed after
verification and native ready-state preparation, not during ingest.
Linux, macOS and Windows also use this boundary for whole Project restores,
including thin reconstruction and local/S3 Project bank restores. Each
component is verified at its exact private repository location; the Project
records the corresponding final absolute path before publication. The move
does not make arbitrary later relocations supported. A process cut before
the move leaves the requested path available for retry; a competing empty
or populated destination is preserved. The staged directory may remain
after a killed process. Other platforms keep the final-directory READY
gate. These are process-exit and no-replacement guarantees, not a claim
about power loss.

A chain failure identifies the base archive, the exact numbered input
(such as increment 3 of 3), or final verification of the restored
head. It preserves the underlying error kind and does not change
successful receipts, archives, or checks. A four-part actual CLI
fixture rejected both a damaged last increment and an invalid base;
scratch was empty after each attempt, and the preserved inputs
verified again at the exact original head.
[Receipt](../../research/exchange/ARCHIVE_CHAIN_DIAGNOSTICS.json).

### Compact single-revision native bundles

Use `ravel bundle write --compact --into BACKUP`; `--base REV` also
supports exact increments. The default writer remains byte-identical raw
native bundle. Compact stores the same native stream in one bounded Zstd
frame with a distinct outer marker. Ravel restore, receive and backup
verification detect it automatically; a chain may mix raw and compact
files. Older readers refuse the new outer marker instead of publishing a
partial restore. The ordinary inner checksum, canonical framed records,
source, exact base, and complete verified graph still govern publication.
Both the encoded and decoded streams are bounded, and an extra frame,
trailing encoded data, truncation or inner corruption is rejected.

Six alternating ext4 pairs used the actual 242-commit history and a
separate incompressible 16 MiB fixture. The real archive held 3,221 objects
and fell from 31,673,215 to 2,178,486 bytes (93.1% smaller). Median write
was 165 → 184 ms and write CPU 147 → 180 ms. Real restore wall time varied
with the filesystem; this is a storage win, not a general restore-speed
claim. On incompressible input, allocated bytes were identical and
compact writing cost more CPU (21 → 48 ms). Use raw for data already
compressed or opaque. Every restore kept the same exact receipt and
passed independent deep verification; raw bytes also matched the
previous qualified writer on the same native source.

[Raw pairs](../../research/exchange/COMPACT_BUNDLE_RESULTS.csv).
Use `scripts/compact-bundle-holdout.py NEW_RAVEL RAW_BASELINE GIT_ROOT SOURCE_PIN EXT4_SCRATCH`
with source `b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428`.
The measured optimized candidate SHA-256 was
`2e200f210ea2d70e81f20b3ac2e1aa18d88334a59b69f2e9254959331a1457ec`.

Named branches and tags can use the same outer encoding with
`ravel bundle write-refs --compact --into ARCHIVE`. Use `verify-refs` and
`restore-refs` as before. The wrapped header still identifies a named-ref
archive, and the single-revision reader will not read it as a revision
bundle. The named-ref header allowance is independently bounded; the
inner canonical roots, logical byte limit and checksum are unchanged.

On six alternating ext4 pairs with the real 242-commit history, adding a
second branch and tag, raw named-ref output was 31,673,640 bytes and compact
2,166,821 bytes. Median write was 151 → 176 ms, and compact restore was
5.64 s against 5.12 s raw on this run. Every archive preserved exact branch
and tag identities, the selected head and the native deep object inventory.
The prior writer's raw bytes matched. Opaque 16 MiB input gained no disk
blocks and cost more CPU with compression. The compressed source-offline
fixture also restored the repository's active/default branches, annotated
and lightweight tags, verified independently, and refused trailing encoded
bytes before publishing any new destination.

[Raw named-ref pairs](../../research/exchange/COMPACT_NAMED_REFS_RESULTS.csv);
add `--named-refs` to the same holdout script. Measured optimized candidate:
`377d5bf54ed0223d14331b2ee45275b5d92e06792f54c2b76f22488eaf64ce8d`.

### Compact Project archives

Add `--compact` to `project bundle` or `project bundle-refs`. These write
the same canonical Project stream in the bounded single-frame encoding.
Restore and verification accept either encoding. The inner Project type
(single Snapshot or named refs), exact pins, native footer, graph and
publication checks still apply. A trailing or truncated compressed frame
cannot publish a destination. These are portable backups, not the live
Project object-bank format.

Thin increments still bind exact canonical raw bytes. A compact base or
target is decoded once into bounded, anonymous seekable scratch alongside
the requested output, before offset-based reconstruction. This can
temporarily require the full decoded space. Whole compressed archive
restore streams without making this raw scratch copy. Expansion restores
the byte-exact raw target even when a compact base and target were used.
Old raw writers still produce identical output.

Six alternating ext4 pairs on two independent repositories with two
Snapshot refs retained the real 242-commit Ravel source history. The
named archive shrank **31,675,944 → 2,174,414 bytes**. Median write
wall was 246 → 190 ms (three paired wins), CPU 136 → 181 ms; restore
wall was 5.06 → 4.05 s (four paired wins), CPU 0.77 → 0.91 s. This is
a storage result, not a general restore-latency claim. A pre-compressed
9.28 MB opaque control saved just 4,350 archive bytes and increased both
write CPU and memory. Every restore was deep-checked with the original
sources offline; first-pair re-exports matched the old raw SHA-256 exactly.
[Raw pairs](../../research/exchange/COMPACT_PROJECT_RESULTS.csv). Reproduce
with `python3 scripts/project-compact-holdout.py NEW OLD GIT_ROOT SOURCE_PIN OPAQUE_ASSET EXT4_SCRATCH`.
Optimized full-feature candidate SHA-256
`3986a0224aff3b85fb8830b9a29d2feb0b842d62171a68a130157b96b2038abd`.

### Wide named-ref archives

`bundle write-refs`, `bundle verify-refs` and `bundle restore-refs` accept
`--byte-budget BYTES` independently. This admits decoded object payload,
not compressed file size. The default remains 2 GiB. Raw and compact
archives retain the same wire format; compact streams also retain an
independent encoded bound, and each object is admitted before its body.
Packed restore and checkout still publish only after exact verification.

The [QOI holdout](../../research/exchange/WIDE_NAMED_ARCHIVE_QOI.json)
wrote and independently verified 2,150,449,846 decoded bytes with two
branches and a tag, then restored the packed working tree with the source
offline. The 2 GiB file matched exactly. Default and undersized admissions
refused without publishing an output. The wide fixture intentionally
repeats bytes; its encoded size is not a compression claim.

The independent `--object-budget` applies to named archive writes, restores
and rehearsal. The default stays at one million typed objects. Choose
`bundle verify-refs --packed` to verify through a fresh packed repository.
A larger packed restore starts a second pack within the private destination
when the first reaches its format limit; no ref becomes visible until all
packs, the footer and the typed closure match. A one-pack receipt is
unchanged, while wide receipts include `additional_packs`.

A [QOI-derived mixed real/synthetic holdout](../../research/exchange/WIDE_NAMED_ARCHIVE_MILLION_OBJECTS.json)
restored and independently verified 1,002,915 objects in two packs
(1,000,000 and 1,278 Blob rows). The exact native tip matched with the
sender offline; default admission refused before creating a destination.
A process cut after sealing the first pack left no visible repository.

### Pack a full Project archive directly on restore

Add `--packed` to `project restore`, `restore-refs`, `verify-bundle` or
`verify-bundle-refs` for a full archive. Existing raw and compact archive
bytes work unchanged. Each independent repository owns its verified
Blob packs; metadata and ref visibility still require the exact complete
archive. A checksum failure or interruption cannot publish half a Project.
Incremental backups can also stream directly into packs with `--base`.

A [two-history holdout](../../research/exchange/PACKED_PROJECT_ARCHIVE_RAVEL_QOI.json)
restored 10,525 objects from real Ravel and QOI histories. The allocated
component stores went from 155.8 MB loose to 58.7 MB packed, with both exact
named refs, exact source files and large test assets. The sender was
offline, and both named and single-Snapshot packed rehearsals verified.

### Wide portable Project archives

Use `--object-budget COUNT` independently of archive byte admission on
full Project writers, restores, rehearsals and `project doctor`. The
default stays at one million typed objects. For a new Snapshot that must
retain a wider component, pass `--object-budget` on `snapshot create`
or on `snapshot resume` for the exact prepared operation. Snapshot
admission is per component; archive and doctor admission covers the
combined archive/verification closure. Required fresh CI and final ref
checks are unchanged.

The [million-object Project holdout](../../research/exchange/WIDE_PACKED_PROJECT_OBJECT_COUNT.json)
combined a QOI-derived mixed history with an independent real Ravel history.
It resumed the same prepared operation after default admission refused,
then restored 1,012,503 exact objects and both named refs with the sender
offline. One repository used two Blob packs and the other used one. The
packed rehearsal independently reopened the Project and removed its scratch.
Thin increments still use separate admission for both inputs. Pass
`--base-object-budget` and `--target-object-budget` in addition to their
existing byte budgets. A [Ravel/QOI recovery](../../research/exchange/PACKED_THIN_PROJECT_RAVEL_QOI.json)
restored the exact 10,528-object target from its 10,525-object base and a
3,575-byte increment. Both live and file-based increments reconstructed
the same full archive; the packed restore and disposable rehearsal succeeded
without either sender. Each undersized object budget refused independently.


Supply `--byte-budget BYTES` independently to a full Project archive writer,
verifier or restore. It admits decoded bytes across all component repositories,
not compressed bytes or a per-repository allowance. The default stays 2 GiB,
and the raw and compact wire encodings are unchanged. Thin increments and
source capsules retain their own admission policies; an explicit full-archive
budget does not silently apply to a thin increment.

The [two-repository Ravel/QOI holdout](../../research/exchange/WIDE_PROJECT_ARCHIVE_RAVEL_QOI.json)
verified 2,248,778,480 decoded bytes for both a portable Snapshot and an exact
two-ref backup. The restore preserved baseline and main and materialized
both distinct 1,082,130,432-byte files byte-for-byte after the source copies
were offline. Default and smaller admissions produced no output.

### Wide thin Project increments

Thin Project build, expansion, verification and restore independently accept
`--base-byte-budget` and `--target-byte-budget` for decoded object payloads.
The 2 GiB defaults and v1 wire encoding are unchanged. A compact base may
still need bounded raw scratch during reconstruction; the target need not
be assembled as a full archive for direct restore.

The [Ravel/QOI holdout](../../research/exchange/WIDE_PROJECT_THIN_RAVEL_QOI.json)
reconstructed the exact 2,249,154,206-byte raw archive from a 3,575-byte
increment and compact base. Both 1,082,130,432-byte materialized files and
both refs were checked with the source paths offline. This is a small-edit,
large-retained-history result, not a general compression ratio.

### Wide native ref inventories

Named-ref write, verify and restore accept a separate `--ref-budget`.
The default stays 8,192. A larger admitted count also admits enough
header bytes for those portable names. The decoded object budget,
canonical role membership, and wire formats are unchanged.

The [QOI ref holdout](../../research/exchange/WIDE_NATIVE_REF_ARCHIVE_QOI.json)
verified a 7.30 MB header with 32,769 refs, then restored ordinary raw
and packed compact archives offline. Exact archive receipts matched.
The active checkout matched the source, and a fresh Git reftable
preserved every ref and passed strict verification. The large set of
synthetic aliases deliberately makes the header very compressible.

## Inspect a backup before restoring

Use `ravel bundle inspect-refs BACKUP` for a native named repository
archive or `ravel project inspect-bundle BACKUP` for a single-Snapshot
or named-ref Project archive. Both accept ordinary and compact archives.
The repository report includes both branch roles, exact named refs,
whether these are a subset, and the declared object count. The Project
report includes its primary Snapshot, named refs when present, and
declared Snapshot and repository counts. Both report the encoded file
size. Use `--ref-budget` to inspect an unusually wide native ref table.

These commands parse only the canonical bounded prefix. They do not
restore scratch, verify object bodies or check the final digest.
`payload_verified: false` is intentional, even for a complete archive.
Use the ordinary full verification before trusting the backup. This
separation is similar to [Git bundle listing versus verification](https://git-scm.com/docs/git-bundle#_options),
with native identity and Project-specific records.

In [a real binary holdout](../../research/exchange/NATIVE_ARCHIVE_INSPECTION_RAVEL.json)
two independently packaged Ravel executables supplied 69.85 MB of source
data. With both original repositories offline, both prefix reports
matched the roots later verified in independent packed restores. This
is an admission and discovery path, not a substitute for verification.

## Check archive integrity without scratch storage

`ravel bundle check-refs BACKUP` and `ravel project check-bundle BACKUP`
check the full archive byte stream, exact typed object closure, named
roots and, for Projects, every declared Commit-to-Tree pin. They use
the ordinary object verifier and archive framing. Blob data is hashed
as it arrives instead of being written to a provisional object pool.
Project repository groups are checked one at a time.

`--byte-budget` and `--object-budget` retain the ordinary archive
admission. `--metadata-budget` bounds retained canonical record
metadata and the small Gitlink shape index (default 256 MiB per
repository), separately from the bounded header and typed object
index. It is not a claim about total resident memory.

A streamed check does not rehearse creation of a working repository
or authenticate the sender. The receipt explicitly reports
`restore_rehearsed: false`. For a final recovery drill use the
existing `verify-refs`, `verify-bundle`, or `verify-bundle-refs`
and the relevant packed or ordinary restore path. `inspect-refs`
and `inspect-bundle` are faster metadata-only observations, not
checks of the payload.

The [paired checks](../../research/exchange/NATIVE_ARCHIVE_STREAM_CHECK.jsonl)
matched independent packed rehearsals for 69.85 MB of executable inputs
and a real Ravel history containing 11,601 objects. The binary fixture
retained 248 bytes of record metadata per owner, excluding the header
and typed indexes. The real history retained 13.32 MB of metadata.
One local history run took 1.15 seconds streamed versus 9.95 seconds
for the packed restore rehearsal; these are different operations,
not interchangeable guarantees.

## Recover selected Project files while offline

```sh
ravel project recover-bundle-paths BACKUP \
  --expect-project PROJECT_UUID --expect-snapshot FULL_SNAPSHOT_ID \
  --component app --path src/main.rs --into NEW_DIRECTORY
```

Use independently recorded Project and Snapshot IDs. This accepts both
single-Snapshot and named-ref archives. Named-ref archives can
serve an exact historical Snapshot as well as a tip. Repeat `--path` for
more files. The result is a fresh plain directory, not a repository,
Project installation, or dependency checkout.

Omit `--component` to use paths relative to the Project Snapshot's mount
layout. This can recover selected files from independent repositories
into one fresh directory. Use an exact mount name to request that
component's full plain tree; do not select the same mount and files
inside it in one operation. The workspace is published atomically,
not one directory at a time.

```sh
ravel project recover-bundle-paths BACKUP \
  --expect-project PROJECT_UUID --expect-snapshot FULL_SNAPSHOT_ID \
  --path app/src/main.rs --path support/schema.json --into NEW_DIRECTORY
```

The receiver verifies the requested native Commit, its pinned Tree,
visited subtrees and every returned file before publishing. With a raw
archive it scans bounded record headers and seeks past unrelated bodies.
A compact archive is a single compressed frame: the first bounded
forward pass keeps planning metadata, and the second keeps only the
verified distinct requested Blobs in a private temporary file. It does
not stage a decoded archive, source repository, or unselected sibling content.
The two compact passes and all budgets are shared across selected mounts.
A compact projection can decode much more data than it verifies.
[Zstandard's seekable format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md)
uses independent frames and a seek table. Ravel does not emit that format:
the two-pass reader preserves existing compact backups instead of adding
a new read-format boundary. Prefer raw archives when fast small selective
reads matter more than archive size.

`--object-budget` bounds scanned headers per pass; `--byte-budget`
bounds selected bodies and charges repeated file copies. Compact
inputs also accept `--decode-byte-budget` per pass and
`--metadata-budget` for retained planning metadata. Compact receipts
report total `decoded_compact_bytes` across the passes. The footer and
unrelated bodies are not verified in either mode, so the receipt has
`full_archive_verified: false`. Use `project check-bundle` to validate
the entire backup.

In the [QOI and Ravel holdout](../../research/exchange/PROJECT_ARCHIVE_PATH_RECOVERY.json),
the original Project and both repositories were removed before recovery.
The selected QOI header matched Git and an independent full packed restore.
Path recovery verified 18,964 body bytes after scanning 937 record headers;
the full restore verified 37.94 MB. One local run took 15 ms versus 453 ms
for full packed restore, which provides a different verification scope.
Reproduce with `scripts/project-archive-path-recovery-holdout.py`.

A [separate full-history input](../../research/exchange/PROJECT_ARCHIVE_PATH_REAL_HISTORY.json)
combined Ravel SHA-256 and QOI SHA-1 histories in a 145.92 MB raw archive
with 12,616 objects. Three ordinary paths, including a nested production
file, all matched the pinned Git bytes after the source Project copies
were removed. The receiver checked 169,961 body bytes. Run
`scripts/project-archive-path-history-holdout.py` with the two exact pins.

The [same real Git histories in compact form](../../research/exchange/PROJECT_COMPACT_ARCHIVE_PATH_REAL_HISTORY.json)
occupied 15.81 MB. Both passes decoded 253.82 MB in total, but the
receiver verified the same 169,961 selected body bytes and returned
the same three Git digests. Re-run the full-history holdout with
`--compact`; this is a scratch/verification tradeoff, not random access.

The [mounted recovery holdout](../../research/exchange/PROJECT_ARCHIVE_WORKSPACE_PATHS_RAVEL_QOI.json)
returned the same four Git files from two independent histories in each
of the raw and compact forms after the original repositories were removed.
Both verified 188,925 selected body bytes; compact decoded 259.88 MB
across two passes. Reproduce with `--mounted`, with and without `--compact`.
