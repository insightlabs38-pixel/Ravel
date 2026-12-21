# Sparse Project workspace export

```sh
ravel --json project workspace materialize review --into /new/export \
  --component app --component docs --include-dependencies
```

A selected workspace pins an immutable Snapshot. Repeat `--component` with exact names or UUIDs from that Snapshot. Without `--include-dependencies` only the named components are read and exported. With it, Ravel follows the exact frozen manifest's dependency graph transitively. Unselected bindings may be offline. If any selected binding or verified object is missing, preflight refuses before creating the export.

The receipt gives the full source Snapshot and source-content identity, then the exact subset of component IDs, mounts, pinned commits and exported file count. The subset is not a complete workspace, and the source-content identity is not a hash of the subset. This creates a fresh plain directory and does not change branches, read dirty component files, create a sparse live checkout, or fetch missing remote objects.

For a single native repository, `ravel --json materialize COMMIT --into NEW_PATH --path lib --path README.md` exports exact files or directory subtrees while creating their required parent directories. It does not descend into omitted subtrees, and still refuses case/Unicode aliases at every traversed directory. Missing or repeated selections refuse before creating the destination. The receipt identifies the full source commit, not a new identity for the emitted subset. An omitted corrupt object does not block a verified subset, but the full export or a repository deep verify still detects it.

### Inspect a remote Project before selecting content

Use `ravel --json remote project-describe PATH --project UUID --branch NAME`,
or place `project-describe` after the normal explicit `remote s3` options.
The command checks the exact named-ref binding and canonical Project-bank
metadata, then reports the frozen Snapshot, manifest, source-content
identity, component names, mounts, independent repository IDs, exact
Commit/Tree pins, and dependency names. It does not download or open
component object bodies. The receipt scope is
`verified_snapshot_metadata`, not a full object verification or a
guarantee that a subsequent fetch will be available.

The filesystem proof used a real 355-commit source and an unrelated
9,924,645-byte asset. Both source repositories and the object bank were
physically absent. A 1,408-byte metadata header still yielded both
exact pins and their dependency. An absent branch and a changed header
refused; restoring the original header restored the identical receipt.
Legacy whole-archive refs still restore normally but must first be
republished in object-bank form for inspection.
[Receipt](../../research/exchange/PROJECT_BANK_DESCRIBE.json).

Use the reported Snapshot with `--expect-snapshot EXACT_ID` on
`project-clone-component` or `project-export-paths`. If the named ref
has advanced before the operation observes it, Ravel refuses before
reading the bank header or creating an output directory. If it matches,
the operation is bound to that observed immutable Snapshot. Omitting
the flag explicitly selects the named ref as it is observed for the
operation. It does not silently select an older historical Snapshot.

The moving-ref fixture published a fast-forward after creating a real
355-commit donor. While the new header was deliberately unavailable,
stale selections were rejected without creating a target. After
restoring the header, matching guards completed exact path export and
a deeply verified independent component clone.
[Receipt](../../research/exchange/PROJECT_BANK_EXPECT_SNAPSHOT.json).

The same precondition applies to full `project-clone` on both providers.
For an S3 resume it is checked before the part stage is opened. It also
works with a matching legacy whole-archive Snapshot. The real moving-ref
test rejected a stale full restore before reading the bank and then
deep-verified both independent repositories after an exact full restore.
[Full receipt](../../research/exchange/PROJECT_BANK_EXPECT_FULL_RESTORE.json).

### Export several exact working trees together

```sh
ravel --json remote project-export-workspace PATH --project UUID --branch NAME \
  --expect-snapshot EXACT_ID --component app --include-dependencies \
  --into NEW_DIRECTORY
```

The S3 command accepts the same selection after its explicit remote options.
Repeat `--component` for exact names or IDs. The optional dependency
closure comes from the one already verified source manifest. A repeated
component is an error even if spelled once by name and once by ID.
Unselected trees and historical payloads are not read. Selected working
files are verified and published together at a new directory on platforms
with atomic no-replace directory moves. The result is only a plain
working export; it does not install any stores, Project refs or remote
fallbacks.

The local proof used a 355-commit donor. Selecting only the app left the
asset subtree absent; including its dependency reproduced the exact
9,924,645-byte asset and both mounts with the source repositories offline.
A missing dependency and an actual process exit immediately before
publication both left the destination absent. The same delivery then
succeeded by exact retry. [Receipt](../../research/exchange/PROJECT_BANK_WORKSPACE_EXPORT.json).

The [actual RustFS workspace test](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50529054448/job/155911174508)
checked both the small selection and the dependency-enabled view with
its 64 MiB segmented file. These are provider-local tests, not WAN
performance measurements.

### Avoid fetching the same large working Blob twice

During one Linux S3 export with multiple mounts, Ravel can retain up to
eight private, already verified file descriptors for outputs of 8 MiB or
more. A second reference to the same exact Blob reads and fully rechecks
that donor to populate a distinct file instead of asking the provider
again. Logical byte and object budgets still charge both appearances.
The staging handles are closed before the workspace becomes visible.
There is no cache between exports and no change to one-component
exports, filesystem remotes or other platforms.

The native fixture verifies that an 8,388,625-byte duplicate saves
precisely one body fetch; the distinct pair sees the same transferred
bytes as the separate exports. A mutated private donor fails validation
before any workspace can be published. This is a transfer-byte
optimization, not a general latency claim.

On [real RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50529816184/job/155913570955),
the shared pair also saved exactly 8,388,625 verified object bytes
versus two one-mount controls. The distinct pair transferred the same
bytes as its separate controls. Both output files matched independently,
had distinct inodes, and changing one in the disposable export left the
other unchanged. All eight provider cases passed. The run does not
establish a WAN or whole-command speedup.

### Export exact paths across several mounts

```sh
ravel --json remote project-export-workspace PATH --project UUID --branch NAME \
  --expect-snapshot EXACT_ID --select apps/core/README.md --select assets/info.txt \
  --into NEW_DIRECTORY
```

Use `--select` instead of `--component` on either provider. Each selection
must be an exact mount or a path under one exact mount; a directory above
several mounts does not select them implicitly. Repeated selections and
combining a whole mount with one of its descendants are refused. This
mode does not follow dependency edges or take `--include-dependencies`.
Use the component mode for a dependency closure.

The receipt names the source Snapshot and content identity and lists the
normalized selections and verified mounted pins. It describes a partial
view, not a complete Project or a new source-content identity. Only
needed Trees and selected files are read; paths that are absent or a
Snapshot guard that no longer matches never publish a partial target.
The final plain directory is published once without replacing an existing one.

The [independent filesystem CLI proof](../../research/exchange/PROJECT_BANK_COMPOSED_PATHS.json)
picked two files across mounts from a real 355-commit donor and left a
9,924,645-byte archive out. A changed named ref, conflicting options and
an absent selected path refused. The focused native test also removed
an omitted Blob from a selected mount; it did not block the two-file
export. A child exit immediately before publication left the target
absent and the exact retry succeeded.

The [exact hosted RustFS job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50532379901/job/155921573272)
passed all eight provider cases. Cross-mount path selection verified its
two small files with fewer than 4,096 counted object bytes; the
dependency-complete control read more than 64 MiB including the omitted
segmented sibling. The previous shared-whole-file control still passed.
This is an exact transfer-scope result on loopback, not a WAN claim.

### Local named workspace paths

`ravel project workspace materialize REVIEW --into NEW --select app/src/lib.rs`
exports exact paths from the named view's pinned Snapshot. Repeat
`--select` for independent paths across mounts, or name a whole mount.
It is distinct from dependency-expanded component selection. It never reads
dirty checkouts, opens omitted owners, creates repository metadata, or
updates the Project ref. Only the selected tree and Blob bytes are verified;
this is not a complete historical backup. Unknown selections, overlapping
whole-mount/path requests, unreadable selected owners, malformed bytes and
occupied destinations fail without publishing a partial result. Tests cover
late failure and successful repair on retry.

Six alternating ext4 pairs against a packed private build used a Project
containing 355 real Git commits (`71018a3`), a library and a separately
stored build archive. The two requested files (1,852 bytes) were exact in
both arms. Full output was 571 files and 16,588,800 allocated bytes;
selected output was two files and 8,192 allocated bytes. Medians were
655 ms full and 18.6 ms selected. This is less work, **not** a speedup claim
for equivalent full output. Exact selection still succeeded with the
unrelated owner offline, while full materialization correctly refused.
[Raw rows](../../research/exchange/LOCAL_WORKSPACE_PATH_EXPORT_EXT4.csv).
The [fixture](../../../../../../scripts/local-project-path-export-holdout.py)
requires distinct binaries and checks that only the candidate exposes
`--select`.

### Stream segmented S3 files into the private export

Selected Project exports now stream bounded remote chunks into an
unpublished file instead of retaining a whole 8 MiB part. The reader
still checks the complete range, size, part digest and exact EOF; the
writer also checks the assembled native Blob before publication. A
missing or changed late part leaves no target, and the exact retry
remains possible. This does not change full clone or resumable receive.

Six alternating loopback RustFS pairs per layout used the same exact
bank and immutable Snapshot within each pair. The 72 MiB selection
matched every byte and both reported transfer counters. Child peak fell
from 24,258 to 16,126 KiB, approximately 7.9 MiB. Median wall time
was 188 to 119 ms (five of six pairs); CPU 138 to 84 ms. The small
unchanged control gave about 15 MiB in both builds, 8.2 versus 8.8 ms
and three of six wall wins, with one unusually slow pair. These are
local real-provider observations, not a WAN or full-clone promise.

[Metered rows](../../research/exchange/S3_SELECTED_SEGMENT_STREAM_METERED.csv).
The [first run](../../research/exchange/S3_SELECTED_SEGMENT_STREAM_PARENT_FLOOR.csv)
retains the timing and exact outcome rows, but its RSS column reflected
the Python launcher's inherited high-water floor. It is not used for
memory. Use the [paired driver](../../../../../../scripts/s3-sparse-segment-stream-holdout.py)
with the disposable provider fixture and the small C launcher
`scripts/s3-holdout-child-usage.c` compiled to the absolute path in
`RAVEL_HOLDOUT_CHILD_USAGE`. Both runs used distinct executables:
`9912a2096aa29c44279a1e484c27b54889ff3fe8792def1fb45f281e22d5b471`
and `619336c96842d47387fccda4177ec180702c54d090a537232c5c9fbea24cf725`.
