# S16 raw Blob pack: first qualification slice

An explicit physical writer packs a caller-selected, deduplicated set of verified loose Blobs under their existing logical IDs. It never deletes or updates loose files, and ordinary repository reads and writes do not use it. No changes to logical objects, repository schema, remotes, or GC policy.

V1 starts with a magic/version and bounded record count. Each record is sorted by full logical ID and contains that ID, a little-endian u64 raw length, and the complete restartable payload. The footer is a sorted fixed-width (ID, byte offset) index, its BLAKE3 digest, and the record-end offset. The writer verifies every packed record before no-clobber same-directory publication. Reader open needs only the header/index, and exact lookup verifies the selected logical Blob with the existing object identity. Copy output remains provisional until verification succeeds. The index checksum detects accidental corruption, not authorization by a publisher.

If the footer is damaged or lost, explicit recovery reconstructs offsets in memory from the bounded record count and verified payloads, without changing the damaged file. Recovery is not a claim about the absence of additional omitted records: a complete required set must come from an independent expected manifest. Corrupt or truncated payloads fail, including during recovery. Normal open does not invisibly substitute recovery.

Limits: 1,000,000 records and 16 GiB record region per pack. Current code packs Blob records, not commit or tree metadata. No partial-Blob authenticity, loose retirement, remote pack publication, or power-loss claim. The section below describes the subsequently qualified additive read catalog. Do not publish a packed-only ref before retention and legacy-reader fencing share the same authority.

The checked-in Linux physical benchmark is available with:
```sh
RAVEL_PACK_BENCH_DIR="$PWD" cargo test --locked --test blob_pack physical_allocation -- --ignored --nocapture
```
It reports physical allocated blocks including loose shard directories and the pack file itself, and warm rotated reads through full logical verification. No cold-cache claim.

Three Linux x86_64 debug-build runs on ext4 gave identical allocation: 22,028,288 loose bytes versus 11,005,952 packed bytes, including loose directories. Apparent bytes actually increased from 10,772,480 to 11,001,908, so the observed savings come from block allocation, not compression. Warm full-verification time fell 41–52% in this small synthetic profile. The write columns measure different work: creating and syncing 4,096 independent files versus creating one verified pack from those already-present files. The rows are in BLOB_PACK_EXT4.csv. This is evidence for an explicit packed lane, not evidence that replacing live loose storage is safe or that other filesystems gain the same amount.

The explicit CLI is independent of normal repository reads and writes:

```sh
ravel pack create --into objects.ravelpack BLOB_ID [OTHER_BLOB_ID...]
ravel pack verify objects.ravelpack
ravel pack extract objects.ravelpack BLOB_ID --into new-file
```

Use `--recover-index` with verify or extract to scan complete records without trusting a missing or damaged footer. Old files are not overwritten. A failed extraction never publishes its provisional bytes.

### Actual Ravel source-history holdout

`bash scripts/pack-holdout.sh` reconstructs three exact Ravel source and test trees from Git and deduplicates all 285 files by logical Blob ID. In the ext4 run, the 162 distinct Blobs occupied 2,572,288 bytes loose and 1,732,608 bytes packed, a 32.6% physical reduction despite a 0.53% increase in apparent bytes. Six interleaved warm, full-verification sweeps fell from 2.83–3.25 ms to 1.89–2.12 ms. Full arbitrary data, very large Blob packs and cold I/O are not represented. Raw evidence is in BLOB_PACK_RAVEL_EXT4.csv.

`ravel --at REPOSITORY pack hydrate objects.ravelpack` verifies the complete pack first and then installs only its exact native Blobs in the selected pool. Existing identical objects are reused. A different or corrupted object is never replaced, metadata/refs are untouched, and this does not resolve missing commit or tree records. If the destination fails partway through, earlier verified local Blobs may remain and a retry is safe. Follow with `ravel verify --deep` to check all referenced data once other missing objects have been restored.

`ravel pack from-revision REV --into history.pack` selects all distinct Blobs reachable from one verified commit and its history. It cannot include uncommitted checkout edits. This is a packing/export convenience; a pack does not contain enough repository metadata to be a backup. Use a native bundle when commits, trees, and refs must be recovered as well.

### Targeted recovery without loose retirement

`ravel pack recover-revision REV --from-pack first.pack --from-pack second.pack --dry-run` identifies absent Blobs in one exact Commit's full native history, verifies the intact loose Blobs and only the selected donor records, then reports what a repair would install. Omit `--dry-run` to install exactly those verified missing objects. Does not copy unrelated pack entries, change references, fetch data, or replace an existing damaged object. If a needed record appears in several packs, the first specified donor wins; a corrupt chosen donor is reported rather than silently hidden. Use `--recover-index` for records whose footer needs explicit rebuilding, or `pack verify` to inspect all records.

Donor files must be regular files. Up to 16 donors, a combined million index rows, and 16 GiB of selected payload are supported. The complete recovery plan is validated before the first install. If the process stops during publication, any prior installed Blob is already verified and safe to keep; the same command on reopen installs only what is still absent. A follow-up `ravel verify --deep` checks every retained root. Recovery does not enable implicit pack reads, change the native format, or confer authority to delete loose data.

The unchanged v1 reader batches footer index rows and keeps contiguous small records in the existing read buffer during verification and recovery. Large-record packs keep the original seek-based payload path. With 65,536 × 256-byte records on warm ext4, eight alternating optimized runs gave median index open 5.00 → 2.53 ms and full byte verification 81.13 → 44.18 ms (seven wins in each). On 512 × 32 KiB records, full verification was 9.74 versus 9.71 ms with mixed timing. Boundary/checksum corruption and recovered-index tests still refuse invalid bytes. See `../../research/storage/PACK_SCAN_RESULTS.csv`; reproduce with `RAVEL_PACK_BENCH_DIR="$PWD" cargo test --release --locked --lib blob_pack::scan_tests::contiguous_pack_io_comparison -- --ignored --nocapture`.

Native bundles and pack writers now write each emitted Blob header and verified payload from one checked loose-file handle. The enclosing length budget and full logical digest/EOF checks remain, with output provisional until its normal publication gate. In eight alternating warm ext4 pairs, emitting 4,096 × 1 KiB records took 46.08 → 34.06 ms median; the 128 × 64 KiB control took 5.50 → 5.05 ms. Framed bytes matched in every pass, and injected trailing bytes were rejected. These timings isolate record emission, not full archive creation. Results: `../../research/storage/FRAMED_BLOB_RESULTS.csv`.

Warm ext4 payload reads now reuse one size-tiered buffer per opened pack (16, 64, or 256 KiB). The same exact v1 boundaries, hash and output are checked. An alternating comparison with the old per-call 16 KiB loop kept the same indexed reader on both sides: 4,096 small records 5.01→3.98 ms; 256 medium records 4.64→3.30 ms; 12 × 8 MiB 58.47→29.10 ms; mixed records 18.54→9.93 ms. The first three improved all eight pairs and mixed improved six. This isolates warmed verified payload reads, not cold storage or end-to-end hydration. The fixed-buffer exploration and exact adaptive confirmation are both kept in `../../research/storage/PACK_RAW_BUFFER_RESULTS.csv` (`buffer_kib_0_is_adaptive=0`). Reproduce with `RAVEL_RAW_PACK_BENCH_DIR=SCRATCH cargo test --release --locked --lib raw_payload_buffer_comparison -- --ignored --nocapture`.

## Optional compact interchange

Add `--compact` to `pack create` or `pack from-revision` for a separate cold-archive format (v2). The default continues to emit **byte-identical raw v1**. Current verify, extract, hydrate, and explicit revision-repair commands accept both pack versions. An older v1-only executable rejects v2 as unsupported without changing either file. Only explicitly attached packs may participate in ordinary reads. Attachment does not authorize loose retirement.

Compact records may store one independently decodable Zstd-1 frame, up to 32 MiB of decoded content, only when it saves at least 5% with framing room. Other records stay raw. The indexed frame bounds constrain stored bytes, and the decoder checks one frame, exact declared length, and full logical Blob ID. Complete verification, recovery scan and selected repair enforce the original 16 GiB logical payload budget. This enables exact point extraction rather than needing to expand a whole pack. A damaged footer can still be omitted when rebuilding an in-memory index; payload corruption is never repaired by ignoring it.

In eight interleaved production-library trials on ext4, production v2 reduced 242 retained source objects from 3.13 to 0.93 MB (70%) and four verified executable revisions from 87.31 to 36.74 MB (58%). The already-compressed and random controls stayed essentially flat in allocated size. The space saving costs CPU: median warm source reads 2.25→4.74 ms and verify-on-write 9.57→21.65 ms; executable reads 25.70→92.30 ms and verify-on-write 133.59→403.57 ms. Use this for cold copies or transfers, not a hot-pack replacement. Exact bytes, deterministic pack output, no-clobber extraction, partial-progress retry after an actual cut, and legacy rejection were checked. Raw rows: `../../research/storage/PACK_COMPACT_RESULTS.csv`; run `RAVEL_CODEC_PRODUCTION=1 RAVEL_CODEC_SCRATCH=EXT4 bash scripts/pack-codec-holdout.sh` (optional `RAVEL_CODEC_EXECUTABLES` as in the trial).

## Explicit live native read catalog

`ravel pack attach PATH` copies one raw or compact Blob pack to the selected repository's native pool (including a bound shared pool). It verifies every record and derives the immutable filename before publication, then atomically admits the exact Blob locator in SQLite. A crash before that transaction can leave an unindexed immutable pack but no partial catalog. Attaching the same verified bytes resumes that interrupted installation. Ordinary reads prefer a present loose file, fall back only for an absent Blob, and still verify the full logical ID. Damage in the selected loose or registered packed representation is not hidden by duplicates. An older live reader keeps its open handle while new packs are added. Neither refs nor any loose records are changed.

Shared pool inventories report loose-file counts and a separate committed packed census; unseen-object estimates are still suppressed when packs exist. Ordinary pools do not authorize retirement. An explicitly guarded pool has a separate, exact duplicate-only [compaction command](SHARED_POOL.md#compact-exact-duplicate-loose-blobs); neither attachment nor repacking runs it. Pack-only storage in the original holdout is a **disposable fixture**, not a user migration recommendation. Fresh, independently restored repositories have a separate fenced publication path below.

In four alternating optimized ext4 CLI trials on three retained Ravel source histories, the disposable packed-only pool used **4.92→3.76 MB** including catalog and ordinary metadata (23% less). Adding 512 noisy small records and four high-entropy 4 MiB objects gave **24.13→20.81 MB** (14% less). Every deep-verification receipt, full exported bundle byte hash, and materialized tree matched. Source-history medians were **8.6→8.3 ms** for deep verification and **19.6→17.7 ms** for bundle writing, but each won only two of four pairs; mixed and materialization timings varied too. No general speed or cold-cache win is claimed. [Raw CLI trials](../../research/storage/LIVE_PACK_RESULTS.csv); reproduce with `scripts/live-pack-holdout.py RAVEL GIT_ROOT EXT4_SCRATCH`.

A preliminary journal-mode-switch variant could return SQLite busy under competing first writers. It was rejected. In the fixed journal mode, all 100 independent first-writer pairs succeeded, three real publication cuts recovered, and an already open reader picked up a new pack without restarting. [Preliminary trials](../../research/storage/LIVE_PACK_WAL_EXPERIMENT.csv) are not the final timing data.

### Additive repacking

`ravel pack repack --from PACK_ID --from ANOTHER_PACK_ID` verifies the named
source packs and combines the exact currently selected Blob routes into one
replacement pack. Use IDs from pack attachment receipts. The command stages a
complete immutable replacement first, then changes the selected routes in a
single conditional catalog transaction. A stale operation cannot overwrite a
newer routing choice. A process cut can leave an already verified extra pack;
a retry is safe. The original files and first-owner locators are not changed.
Previously opened and older readers can continue using those original copies.
A deep pool audit verifies both the original and active routes, including
every physical pack identity. A missing or misdirected active route fails
rather than silently serving an alternate.

The explicit operation is limited to 2–16 source packs, 32,768 moved Blobs,
128 MiB decoded, and a 512 MiB source scan. It does not change refs, delete
loose data, or reclaim any disk space; it can temporarily or permanently
increase disk use. `--compact` selects the existing verified compact format.
The no-removal boundary is deliberate; unlike
[Git's multi-pack maintenance](https://git-scm.com/docs/git-multi-pack-index),
there is no separate expire command until old-reader and retained-root fencing
is qualified.

In a disposable packed-read fixture on ext4, six interleaved fully verified
sweeps across 12 fragmented packs fell from 494 to 57 ms after repacking;
the two-pack control had nearly identical medians (9.3 ms each) but was slower in five individual pairs. In a second
holdout of 109 real Ravel source paths across two Git snapshots and 136
distinct retained Blobs, eight native deep-verification pairs fell from
about 19 to 6 ms. Both old and new readers exported the exact same bundle
and agreed on all verification fields. The latter replacement added 2,363,017
file bytes; no prior copy was removed. This is a warm packed-fallback result,
not a speed claim for ordinary loose-first reads or cold storage.

[Fragmented fixture](../../research/storage/PACK_RELAYOUT_READS.csv) and
[real history](../../research/storage/PACK_RELAYOUT_HISTORY.csv).
For the first, set `RAVEL_RELAYOUT_BENCH_DIR=EXT4` and run
`cargo test --locked --lib measure_verified_routed_reads -- --ignored --nocapture`.
For the second, extract `src` from Git commits `04cfcf5` and `7ff6d65`
into separate directories and set `RAVEL_RELAYOUT_CORPUS_A` and
`RAVEL_RELAYOUT_CORPUS_B` respectively. Then run
`cargo test --locked --lib measure_relayout_with_real_repository_history -- --ignored --nocapture`.

### Preview a repack without writing

Add `--dry-run` to `ravel pack repack --from PACK_ID --from PACK_ID`
and keep `--compact` if that is how the replacement would be encoded.
The preview shares the source and active-route checks of the real
operation. It reports decoded payload bytes and a byte upper bound for
**one replacement file**, including its record framing and index. Raw
encoding has exactly that size if a file is written; compact encoding
can use less. This is not a disk-space reservation or total scratch
estimate. Existing packs stay in place. The later write reads and checks
current routes independently.

To require the same plan for the write, take the `plan_id` from the
preview and pass `--expect-plan PLAN_ID` to `pack repack` with the same
inputs and encoding. The ID binds the pool, source packs, selected
records and their active routes. An unrelated catalog addition does
not change it. A different pool, encoding, or selected route fails
before replacement staging without skipping the normal source checks
on a matching plan. The ordinary publication transaction still
compares each live route before it changes. The ID is a stale-decision
guard, not a reservation or attestation.

If fewer than two sources contribute active routes, there is nothing to
repack. That receipt records the no-op without claiming a payload or
file verification. Otherwise the preview checks the exact source files,
reads their selected record lengths, and writes no pack or catalog state.

The independent [CLI receipt](../../research/storage/PACK_REPACK_PREVIEW.json)
verified two real Git-derived source Blobs. The raw preview's 535,333
bytes matched the actual file exactly; the compact preview bounded above
the actual 5,354-byte file. The compressible input deliberately
illustrates the bound, not a typical compression ratio. A damaged source
refused without publishing changes; exact replays preserved both original
pack bytes and the repository ref.

### Unpublished attachment staging

New native attachments use the reserved `packs/staging-attach-v1` shelf.
Writers hold a shared lease before creating any of its payload files, and
`ravel pack staging` takes the exclusive lease for a bounded read-only report.
It refuses while an attachment is active. `ravel pack staging --cleanup`
explicitly removes recognized private stages after their writers are gone;
unrecognized entries cause cleanup to refuse before removing anything.

The lease and namespace are independent of pack catalog authority.
The command does not inspect or remove named packs, catalog rows, loose
objects, legacy scratch files, or any root. A pack installed at its immutable
named path but not yet registered is **not** staging and is never removed
here. The reported byte counts are file lengths, not an allocated-space
estimate. Cleanup can be retried after a partial filesystem error. Only
disposable fixtures are used for process cuts and staged-file deletion;
this is not a power-loss or general reclamation claim.

## Fresh packed receivers

`ravel bundle restore FULL --into NEW_DIRECTORY --packed` verifies the
complete full bundle and streams checked Blob records into a compact pack
inside private staging, without creating a temporary loose Blob tree.
The receiver itself gets only ordinary Commit/Tree metadata and the checked
pack catalog. It deep-verifies its entire exact history with its own catalog
before publishing the main ref, readiness and then the directory.
No existing repository, archives, shared pool, or prior loose copies are
edited. Incremental bundles and bundles with no Blob are refused by this
explicit layout. Standard restore remains the default.

The new repository has a v17 compatibility floor before it can be opened.
A distinct exact prior v16 executable opened the ordinary restore but
refused both verification and attempted staging on the fresh packed
receiver; the new executable confirmed its metadata and index were
unchanged. Existing repositories are not bumped merely by opening them.
New local writes can add loose records; re-exporting a mixed repository as
an ordinary full bundle permits rehydrating the complete exact history.

Real subprocess exits after pack attachment, after the fence/ref but before
readiness, and before directory publication left no visible destination.
Fresh retry passed. A process loss can leave an abandoned private temporary
directory beside the destination; this is not an automatic cleanup or a
power-loss claim. Temporary storage includes a private candidate pack and
its checked catalog installation before publication, not a loose Blob tree. The method does not fence old
processes already using an existing repository and is not an in-place
retirement procedure.

On exact `fc4458c`, four alternating x86-64 Linux/ext4 restores each of a
242-commit Ravel history and its opaque-data control reproduced the same
native Tree and independent materialized byte/mode digest. This is physical
allocation for the whole fresh repository, including its catalog and ordinary
metadata, not only packed payload size.

| History | Retained: loose → packed | Restore median | Separately sampled peak: loose → packed |
| --- | ---: | ---: | ---: |
| Real source | 40.89 → 17.29 MB | 2.20 → 4.79 s | 40.89 → 67.70 MB |
| Same history plus opaque controls | 59.82 → 34.32 MB | 3.08 → 4.96 s | 59.83 → 120.66 MB |

The initial layout is therefore a **retained-space** option, not a faster
restore or the way to recover when only minimal free space remains. Peak
measurements are separate sampled lower bounds and were not interleaved with
timed runs. [Raw results](../../research/storage/PACKED_RESTORE_EXT4.csv) and
[reproducer](../../../../../../scripts/packed-restore-holdout.py). Native Windows
[155799507908](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50492971610/job/155799507908)
ran the actual packed history and publication-cut tests; all four hosted
platforms passed.

### Direct streaming versus the initial packed receiver

The next reader uses the Blob subsequence of sorted bundle records and
backpatches only the private pack's count. It checked the same bundle
footer, record identities, immutable attachment, v17 floor and final
native closure. It produced the same physical pack ID for all twelve
rotated packed comparisons, and every independent result Tree and
materialized output matched. Retained allocation remained unchanged.

| History | Initial packed sampled peak | Streamed sampled peak |
| --- | ---: | ---: |
| Real source | 67.71 MB | 26.71 MB |
| Same history plus opaque controls | 120.66 MB | 60.71 MB |

The mixed holdout's restore median was 5.82 → 2.47 s (5/6 faster, 1.97 →
1.14 CPU-s). Early source-history timings overlapped a compilation restart;
they are retained in the raw receipt but are not used as isolated wall
evidence. Peak samples were taken separately, after compilation, with no
timing assertion. Raw ordinary restore remains the default and the mixed
streamed case still used slightly more peak space than ordinary restore.
[Raw rotated receipts](../../research/storage/PACKED_STREAMING_EXT4.csv).


### First concurrent attachment on APFS

A macOS runner returned ENOENT to one of two first pack writers while
both tried to initialize the lease. This is consistent with the documented
[concurrent nonexclusive openat creation behavior on macOS](https://github.com/golang/go/issues/81246).
The shelf now opens an existing lease without creating, or uses an
exclusive nofollow create for the first writer and reopens the winner
on AlreadyExists. All writers hold the same inode; exclusive cleanup
is still refused while they are active. It never recreates a lock just
because a normal existing-lease open fails with another error.

`ravel bundle restore-refs NAMED_ARCHIVE --into NEW_DIRECTORY --packed`
uses the same private streaming verifier for a full named-ref archive.
It preserves the repository UUID, default and active branches, exact
named branch and tag targets, and annotated tag objects. Original
detached signatures can still be verified against their explicit
trusted key. The worktree and staged index stay outside the archive.
The v17 layout fence applies before the new repository becomes visible;
ordinary named restore is still the default.

The named-ref holdout combined a real 242-commit source history with an
independent Git root. With the sender removed, all five selectors (three
branches and two tags) materialized exact bytes and modes, and re-export
matched the 2,172,330-byte input archive exactly in every run. Each
receiver retained the same 3,225 logical objects.

| ext4 metric | Loose | Packed |
| --- | ---: | ---: |
| Retained allocated bytes | 40,849,408 | 17,297,408 |
| Retained inodes | 3,490 | 1,778 |
| Sampled peak allocation | 40,853,504 B | 26,722,304 B |
| Median wall time, four rotated runs | 2.18 s | 3.12 s |
| Median CPU time | 1.05 s | 1.12 s |

All four timed packed restores had higher wall time. The measured
benefit is physical storage, not speed; this remains opt-in. Peak
allocation was sampled in separate runs. See the
[raw results](../../research/storage/PACKED_NAMED_EXT4.csv),
[build pin](../../research/storage/PACKED_NAMED_EXT4.meta) and
[reproducer](../../../../../../scripts/named-packed-holdout.py).

### Publish the private pack from its own catalog stage

Both packed receivers now use the same owned pack file from first write
to final catalog publication. They independently hash the backpatched
physical bytes, verify every frame under the existing catalog writer
lease, sync and publish without replacement, then check the complete
native closure through the finished catalog. An ordinary external pack
attachment still copies its potentially independent source before
verification. No live objects are retired.

| Named holdout | Packed copied peak | Single stage peak | Retained in both |
| --- | ---: | ---: | ---: |
| 242-commit real source and unrelated history | 26,816,512 B | 17,301,504 B | 17,297,408 B |
| Same histories plus 24 MiB opaque file | 77,053,952 B | 42,467,328 B | 42,463,232 B |

Peak samples were separate from six rotated timing pairs per family.
Each pair matched the physical pack ID, exact exported archive, and
all five checked-out ref selectors. The real-source median was
2.36→2.41 s wall and 0.892→0.898 CPU-s; the mixed median was
2.34→2.58 s wall and 1.105→1.086 CPU-s. This is a reduction in peak
disk demand and writes, not a restore-latency claim. A first version
using a generic read-to-hasher buffer showed higher source CPU; the
final comparison gives both publishers the same 256 KiB read loop.

Actual child exits before and after private catalog publication and
around outer-directory publication exposed no partial destination.
Independent tests confirmed the final pack is the same file that was
staged. [Source pairs](../../research/storage/PACKED_STAGE_EXT4_0.csv),
[mixed pairs](../../research/storage/PACKED_STAGE_EXT4_24.csv),
[exact build pins](../../research/storage/PACKED_STAGE_EXT4.meta), and
[reproducer](../../../../../../scripts/named-packed-holdout.py) (`--baseline-packed`).
The [initial comparison](../../research/storage/PACKED_STAGE_INITIAL_EXT4.meta)
retains its independent source and mixed receipts alongside the final data.

For warm Unix live reads, bounded positional access can verify a
different record while the regular reader is busy with the same pack.
[Same-pack contention, exact checks, and controls](../../research/storage/PACK_SAME_FILE_CONTENTION.md).

### Larger guarded relayouts

`pack repack --source-budget BYTES --payload-budget BYTES` independently
limits physical source-pack verification and decoded replacement bytes.
Use the budgets on both the dry run and the guarded execution; the plan
ID itself grants no byte budget. Defaults stay at 512 MiB and 128 MiB,
and the pack format bounds are unchanged.

The native builder writes directly to one leased staging file instead of
writing and recopying the complete replacement. The catalog verifies the
full physical file and every decoded Blob before switching routes. A cut
before registration leaves one recognized unpublished file, which staging
cleanup can remove without touching the old routes. The 140 MiB repack
matched the ordinary pack builder byte-for-byte and kept both original
packs exact. No live reclamation is enabled.

### Wider packed local receives

`ravel remote clone REMOTE --into NEW --packed --byte-budget BYTES
--no-checkout` verifies and installs the exact history without creating
working files. The ordinary 2 GiB decoded budget and checkout behavior
are unchanged when the new flags are omitted. An explicitly budgeted
receive checks the aggregate declared Blob lengths before streaming
bodies, accounts for all decoded metadata, and verifies the actual
installed closure before publishing. The resulting allocation can be
much smaller than the decoded byte budget.

The packed receiver also uses a disjoint metadata-group catalog when the
selected closure exceeds one group. Existing singleton groups still
use schema 18; multiple groups require schema 19. The source pool and
ordinary live publication behavior are unchanged.

The range catalog is narrower than [Git's multi-pack index](https://git-scm.com/docs/multi-pack-index):
these groups are disjoint, so a complete global object-to-pack table is
unnecessary. Like a [Borg forward compaction transaction](https://borgbackup.readthedocs.io/en/1.4-maint/internals/data-structures.html#compaction),
the new files are prepared before committed state refers to them. Ravel
keeps this path confined to fresh destinations; no live segment or loose
file is retired by the operation.

The explicit receive budget applies to this local filesystem workflow.
It does not raise archive wire limits or provider limits on other commands.

The [QEMU packed clone](../../research/storage/WIDE_NATIVE_CLONE_QEMU.json)
received 6,722,267,804 decoded bytes from the verified filesystem remote
under an explicit 8 GiB budget, wrote a 2.14 GB native pool, and reopened
with all 327,462 native objects verified. An explicit 2 GiB budget left
no destination. The exact clone contained repository history only. The
Windows GNU test binary cross-linked; native Windows execution of this
wide case is not claimed.

Create a populated remote directly with
`ravel remote init NEW_REMOTE --seed NATIVE --seed-commit FULL_NATIVE_ID
--byte-budget BYTES`. It copies only the selected Commit closure to the
new remote's main branch, without sharing the source pool or transferring
dirty files. The remote becomes visible only after independent verification.
Use the ordinary guarded push for later incremental updates.

In the [real Ravel and QOI checks](../../research/exchange/PACKED_REMOTE_SEED_REAL.jsonl),
the source went offline after seeding. A packed clone of each remote
preserved its full selected history and passed independent Git fsck.
An insufficient budget left no remote behind.
Reproduce with `scripts/packed-remote-seed-holdout.sh RAVEL LOCAL_GIT EXACT_REVISION SCRATCH`.

A packed filesystem clone can also opt in to `--reuse-pack`. It copies the
physical Compact pack only when the source has one committed pack whose
sorted identifiers match the complete selected Blob closure. Subsets and
other layouts use ordinary streaming encoding. The receiver still charges
the decoded-byte budget, verifies the copied pack and its object bodies,
and proves the complete native closure before publication.

In [two interleaved QEMU pairs](../../research/storage/PACK_REUSE_QEMU_PAIRS.jsonl),
median receive wall time was 80.8 s streaming and 52.4 s reusing. Both
independently verified 6.72 GB of decoded data, the same native tip, and the
same physical pack. This measures warm local filesystem receipts on one
machine; it is not a network or cold-storage claim. Reproduce with
`python3 scripts/packed-clone-reuse-holdout.py RAVEL REMOTE NATIVE_TIP SCRATCH`.

### Uneven packed indexes at repository scale

The locator no longer drops a recently used large index just to retain
a much smaller index when doing so would exceed the existing total row
budget. It uses the small checked reader for that read without retaining
it. A shift to sustained small-pack traffic ages out this protection.
Catalog lookups, physical pack validation, payload checks, retained row
budget and pack format are unchanged.

A real QOI history widened with 1,001,000 distinct generated bodies
produced 1,002,915 typed objects and two very uneven compact packs.
Deep verification of the same exact objects took about **296 s → 43 s**
in the observed debug runs, without changing the row cap. This is the
uneven-pack case, not a claim about ordinary repositories or the
complete migration. On the original 934-object QOI graph, six rotated
pairs were mixed (approximately 64 ms versus 60 ms median) with exact
matching reports. A separate bounded-cache test verifies both an
alternating reader and a genuine shift to the smaller pack.

Reproduce the scale fixture with
`scripts/git-million-object-holdout.sh RAVEL REAL_GIT EXACT_COMMIT SCRATCH`.
Given an independently retained native fixture, compare exact reports
with `python3 scripts/packed-cache-verify-holdout.py OLD NEW NATIVE OBJECT_BUDGET`.
