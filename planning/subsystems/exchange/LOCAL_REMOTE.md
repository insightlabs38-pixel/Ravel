# Filesystem repository exchange

The local remote is a native filesystem directory, not a server. Its permissions define who may publish. Format and ownership of ordinary native repositories, standalone bundles, and the S3 adapter are unchanged.

- `ravel remote init PATH` creates the remote. `remote push PATH --from REV --branch NAME` creates a ref; add `--expect EXACT_ID` for a verified fast-forward. A competing change cannot be overwritten.
- `remote fetch PATH --branch NAME --into TRACKING [--base EXACT_ID]` verifies the selected closure and installs a new inactive branch without editing working files. A supplied base must be a strict ancestor, valid in the receiver, and consistent with the source inventory.
- `remote clone PATH --branch NAME --into NEW_DIRECTORY` materializes a fresh verified repository with its own identity. The private clone pool groups directory barriers before publishing its internal ref; every payload is still individually checked and flushed. On Linux, macOS and Windows it publishes the complete prepared checkout and metadata with one same-volume no-replace directory move. A process cut before that move may leave a private staging directory, not the requested destination; a late occupant is never replaced. Unix and Windows `remote pull PATH` use the guarded fast-forward/worktree recovery path. Windows uses the native regular-file executor. Pull refuses conflicting edits, preserves unrelated files, and does not move the active branch on a stale expected head.

To discover the exact guard for a subsequent transfer, use
`ravel --json remote head PATH --branch NAME`. It reads only the named
repository ref, returns `head: null` for an unpublished name, and does
not verify the Commit or its payload. Another publisher can still
advance after this observation: pass the returned ID to
`--expect-head` when fetching, cloning, exporting paths, or pulling.
An exact Unix pull applies only the verified Commit it observed, even if
the upstream branch moves again during object transfer. Existing dirty
worktree and competing local ref protection still apply.

Direct local exchange uses the same native object types, exact payload identities, depth/record/byte bounds, and canonical accounting as the file bundle. It verifies transferred Blobs from one source handle into the destination's checked staging path and never relies on size or existence alone. It does not create a temporary full bundle. An interruption can retain verified immutable objects, but a ref is not advanced before the exact closure is available and the ref expectation is checked again.

Independent tests compare full/thin receipts against ordinary file bundles, corrupt both sides separately, exercise a competing publisher and process exits before push and clone publication, and prove retry from the exact verified objects. Dirty worktree refusal and exact pull are covered by the prior workflow. The optimized holdout script seeds ordinary native histories and checks every transfer's receipt plus independent native deep verification.

`python3 scripts/local-remote-holdout.py BEFORE AFTER EXT4_SCRATCH` alternates order over four fresh destinations per family (optimized binaries, repeatedly used immutable source). On the final candidate:

| Workload | Full push | Clone | Incremental push | Incremental fetch |
|---|---:|---:|---:|---:|
| 1,024 × 1 KiB | 1.78→1.59 s | 2.98→1.74 s | 67→56 ms | 54→51 ms |
| 6 × 8 MiB | 205→122 ms | 459→205 ms | 219→119 ms | 295→123 ms |

All 16 large-data pairs and all four small-file clone pairs were faster; small push/fetch timing varied. The direct-only experiment had slowed the small clone (2.79→3.03 s), which is why the final candidate also groups directory barriers in the still-unready clone. [Raw paired runs](../../research/exchange/LOCAL_REMOTE_TRANSFER_RESULTS.csv) include both variants. Every compared receipt matched and transferred histories independently passed deep verification.

## Independent Project exchange

The same filesystem remote can retain independent Project histories without mixing them with ordinary repository refs. `ravel --at PROJECT remote project-push PATH --from SNAPSHOT --branch NAME [--expect EXACT_SNAPSHOT]` publishes one exact, complete Snapshot ancestry using a verified canonical header and native objects. `remote project-refs PATH --project UUID` lists named refs only for that Project; `remote project-clone PATH --project UUID --branch NAME --into NEW_DIRECTORY --reference IMPORTED` restores the pinned Project and its independently identified component repositories.

The local Project object bank reuses logical objects across component repositories and across generations, while a restored Project still receives independent native pools and its exact retained pins. For a reused object the bank independently verifies the stored bytes and flushes the touched directory entries before ref publication; it does not reread that payload from the source. New objects copy directly through the existing expected-ID writer; `object_transfer` separates unique copied payload bytes from unique verified reused bytes and excludes header/directory overhead. The catalogue checks the earlier generation again after object and header publication. A current ref only accepts exact fast-forward ancestry. A bad retained object blocks an update rather than being overwritten. Old v1 full-archive refs remain cloneable and can migrate at the same Snapshot without retiring their archive.

Tests cover exact independent two-pool restoration without the originals, same-size corruption before publication, stale/non-descendant pushes, a competing winner, and a process cut before ref publication followed by a retry that copies zero objects. Local S3-independent fixtures exercise the same archive and content contracts; the S3 provider also has its own qualified object-bank profile. A clone is fresh-only; this is not an in-place Project synchronization command.

Four alternating optimized runs per family on ext4, with exact receipts and independent deep checks on every clone:

| Three-repository holdout | Full archive → object bank update | Physical bytes after update | Initial push |
|---|---:|---:|---:|
| Shared 12 MiB object, 2 KiB edit | 101→30 ms | 75.58→12.73 MB | 117→43 ms |
| Disjoint 36 MiB, 2 MiB edit | 82→33 ms | 77.68→40.04 MB | 81→93 ms |

The updates copied 2,350 and 2,097,454 native payload bytes, respectively, and verified the retained records instead of writing their payloads again. All eight updates improved. The disjoint initial push has no deduplication and regressed, and clone timing varied in that control. Reproduce with `python3 scripts/project-remote-holdout.py ARCHIVE_BIN OBJECT_BANK_BIN EXT4_SCRATCH`; see [raw paired receipts](../../research/exchange/PROJECT_REMOTE_OBJECT_BANK_RESULTS.csv).


### Recover just one published Project component

`ravel remote project-clone-component REMOTE --project UUID --branch PUBLISHED
--component NAME --into NEW_REPOSITORY` pins one named Project Snapshot and
copies only the selected repository's Commit closure into a fresh native
repository. The result keeps the component repository UUID, exact pinned
Commit and tree, and reports declared sibling dependencies without fetching
them. It sets a single `main` ref and leaves the working files unmaterialized.
This is not a partially valid Project clone and does not move any remote ref.

The filesystem remote must have the verified object-bank representation.
Republish the same exact Snapshot if an old archive-only ref needs migration.
In the offline fixture, full Project restore refused after a 4 MiB sibling
payload went missing, but application-only recovery verified both application
commits and copied under 4 KiB. Removing a needed application Blob correctly
prevented publishing a usable destination.

For a wide fresh native clone, independently verified object population
now uses up to four bounded workers on separate existing pool directory
shards. No ref is published until all workers and their durability checks have
finished. Small clones, existing destinations and ordinary fetch/push keep
the serial path. On the actual 3,221-object source-history fixture the median
fresh clone dropped from 10.51 to 5.54 seconds, with identical output and
physical allocation. [Benchmarks and controls](../../research/exchange/PARALLEL_CLONE.md).

## Export selected remote paths without cloning

`ravel remote export-paths REMOTE --branch main --select docs --select Cargo.toml --into NEW_DIRECTORY`
pins the exact current native commit of that ref and exports those relative
paths with their original directory structure. A selected directory includes
its descendants. It does not fetch Commit ancestry, read omitted Blob
payloads, or create a partial native repository. Selected paths must exist
and be materializable under the ordinary mode, depth and path constraints.
The resulting directory has no native metadata or permissions to write
remote refs.

On Linux, macOS and Windows a prepared sibling directory is published
without replacing any occupant. An incomplete staged export is never
passed off as the requested destination. The same `export-paths` action
is available with explicitly configured `remote s3`. Its receipt also
reports native metadata and payload bytes received (not descriptor,
retry or HTTP overhead). A selected segmented Blob is checked part by part
and against its complete native identity before publication. The local and
S3 fixtures remove unselected data and still export the required exact
bytes; missing or damaged selected data fails closed. The RustFS lane
exercises both a selected segmented file and a tiny sibling while omitting
the segmented body.

### Selected Project component paths

`ravel remote project-export-paths REMOTE --project UUID --branch main --component app --select docs --into NEW_DIRECTORY`
materializes just those exact component-relative paths. It checks the
authenticated committed Project header and the selected native Commit, trees
and Blob bytes. It does not load unselected component payloads or earlier
revisions and does not create checkout metadata. Missing selected data or an
occupied destination refuses without replacing anything.

## Clone with a packed local layout

`ravel remote clone PATH --branch NAME --into NEW_PATH --packed` creates
an independent working clone with its historical Blobs in a verified
pack. The default remains the ordinary loose clone, particularly for
small repositories or use with older Ravel binaries. Use the same
working-file mode rules as the normal clone. A history with no Blobs
requires the ordinary clone.

The packed mode streams from the selected filesystem ref into an owned
catalog stage without a full intermediate archive or loose destination
Blob writes. Native Commit and Tree identity, exact whole closure,
checkout bytes and publication barriers are still checked. The new
directory is published once without replacing an existing path. Its
schema-17 compatibility fence is in place before publication. No source
ref, pool or storage policy is changed, and this option does not apply
to S3 remotes.

The [three-arm Linux/ext4 holdout](../../research/exchange/PACKED_LOCAL_CLONE.md)
kept the same exact 355-commit closure, all working bytes and modes,
and cut retained allocated metadata from 58.79 to 24.92 MB. Its
bounded metadata workers took the packed clone from 4.003 to
2.298 seconds median (ordinary clone 4.260 seconds). All six real
comparisons favored the packed path with workers. The tiny control
was slower and larger than ordinary cloning. Exact older v16
refused both reading and staging on the new packed receiver.

The current owned clone drops its cached native pack and catalog handles
before moving the already verified metadata root. The [actual Windows
rerun](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50535644429/job/155931838795)
passed the full packed-clone publication and interruption test that
previously failed at the move. Linux x86-64, Linux ARM64 and macOS passed
the same source; the performance comparison above is Linux only.

### Bind a standalone restore to its observed Commit

`ravel remote list PATH` reports the named standalone Commit heads.
Use that exact ID with `--expect-head COMMIT` on ordinary or packed
`remote clone` or on `remote export-paths`. If the named ref has
advanced before it is observed, the operation refuses before reading
its bodies or creating a destination. It never silently selects the
old Commit. With or without the guard, subsequent work uses the one
Commit observed for that invocation. Project selections use their
separate `--expect-snapshot` guard.

The [independent moving-head receipt](../../research/exchange/STANDALONE_REMOTE_EXPECT_HEAD.json)
used a real 355-commit Git-derived source. With the current payload
temporarily unavailable, an older expectation refused ordinary,
packed and sparse reads without a destination or stage. Restoring
the same payload let all three exact-head requests verify independently
across 356 native commits.

### Compare histories before transferring

`ravel remote compare REMOTE [--from REV] [--branch NAME]` reports
ahead, behind, divergence, equality, unrelated histories, or an
absent remote branch. Counts are unique Commit identities on each
side, and the report lists all maximal common bases. Both owners'
Commit metadata is verified independently within the ancestry budget.
An absent remote branch reports just the selected local endpoint,
rather than inventing ancestry counts. Each named endpoint is
captured once; the report is not a continuing lease on either ref.

This is a local-filesystem operation. It reads no Tree or Blob
payloads, transfers no objects, and does not edit refs, staging,
or working files. A later push still needs its own expected remote
head. In a real 242-commit Ravel history, the command reported a
one-commit deficit, then exactly one independent Commit on either side.
The common base, remote and local refs, and a dirty local file matched;
the client did not acquire the remote Commit during comparison.
[Exact receipt](../../qualification/LOCAL_REMOTE_COMPARE_PROOF.json).
Reproduce with `python3 scripts/local-remote-compare-dogfood.py RAVEL RAVEL_GIT EXT4_SCRATCH`.

### Larger native filesystem transfers

`push`, `fetch`, `pull`, and ordinary `clone` accept
`--byte-budget BYTES`. They retain the 2 GiB decoded default. Clone charges
the full selected history; an incremental transfer charges the exact
object inventory beyond the verified base, including data already copied
by an interrupted attempt. The limit does not change S3 or archive wire
formats. A refusal leaves refs and working files untouched, although
already verified immutable objects may remain in an existing pool.

A [real QOI history with two controlled large files](../../research/exchange/STANDALONE_FILESYSTEM_WIDE_BUDGET.json)
needed 2,164,261,576 decoded delta bytes. An explicit 3 GiB budget admitted
the guarded push, tracking-only fetch, pull, and full ordinary clone.
The original native source was offline for receive. Both materialized
copies matched the expected bytes, and independent deep checks passed.
Lower-budget controls published nothing. Reproduce with
`scripts/filesystem-repository-wide-holdout.sh`.
