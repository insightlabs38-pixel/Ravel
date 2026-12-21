# Optional S3 repository remotes

Build with `cargo build --locked --features s3`. Default standalone builds do not compile the optional provider. Set `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` for the intended endpoint, optionally `AWS_SESSION_TOKEN`. The transport uses the established Rust `object_store` S3 client and path-style access. It accepts only HTTPS except for explicit loopback fixtures. Credentials are not copied into repository config, bundles or error output.

```sh
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example init
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push --expect EXACT_OLD_HEAD
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example clone --into fresh
```

The repository profile also supports `list`, `fetch --into TRACKING [--base EXACT_OLD_HEAD]`, and Unix `pull`. Fetch moves only a new inactive ref; pull uses the same guarded native worktree transition as local transfer. Source Blob and metadata IDs are native, not S3 ETags. Remote objects are verified before ref publication, and remote ref writes use the observed ETag plus an explicit fast-forward expectation. The adapter proves both conditional operations on a fresh disposable probe key before ref writes. A non-qualifying endpoint is refused rather than receiving an unconditional ref overwrite. Use a dedicated prefix and endpoint, and do not mutate Ravel objects outside the protocol. The adapter needs read, list, and write permissions there; it attempts to delete its own probe key but does not delete repository objects. On ambiguous network failures, inspect the ref before retrying.

Run `probe-conditional-writes` under the same endpoint, bucket and prefix
to distinguish duplicate-create rejection from matched and stale update
behavior. It writes only one fresh disposable probe object, checks its
bytes independently, attempts cleanup, and leaves the remote uninitialized.
The observation is not authority for a future write; the normal guard remains.

[RustFS 1.1.0 and Garage 2.6.0 receipts](../../research/exchange/S3_PROVIDER_CONDITIONAL_PROBE.json)
show a practical distinction: RustFS rejected both prohibited writes;
this Garage fixture accepted both, and Ravel refused native initialization.
Garage still served a separately copied, exact immutable 12.76 MB artifact
without the sender; corrupting one fixture part produced no output directory.
No mutable refs, release authority or native publication on Garage were tested
successfully. To reproduce the pinned read, use `scripts/qualify-s3.sh
--fixture-command bash scripts/s3-read-mirror-holdout.sh RAVEL PAYLOAD GARAGE
scripts/qualify-garage.sh` with a verified loopback Garage binary.

For an exact guard without a prefix listing, use the repository
`head --branch NAME` subcommand (with global `--json` for automation).
It validates the remote marker and the named ref, not the referenced
Commit or its payloads. Missing branches return `head: null`. Discovery
does not make the later transfer atomic: use `--expect-head` when
fetching, cloning, exporting paths, or pulling. A guarded Unix pull still
requires a verified fast-forward and a safe worktree.

The standalone repository profile keeps existing raw records for Blobs up to 64 MiB and bounded canonical metadata. Larger Blobs up to 512 MiB use a versioned ordered descriptor and immutable parts of up to 8 MiB. An exact clone checks each part and streams it directly to the unpublished native pool object, where the full Blob identity is verified before publication. A present raw record is never bypassed. An older reader can still use raw-only histories but refuses to finish a clone/fetch of a history with segmented Blobs. The 2 GiB logical transfer and object count limits remain. Already confirmed objects and unchanged parts are not uploaded again; standalone push receipts count new native records and uploaded object-body bytes, excluding descriptor and control overhead. An interrupted upload can leave immutable unreferenced parts; retry verifies and reuses them. Neither profile uses the provider multipart API or implements remote garbage collection. Run `bash scripts/qualify-s3.sh` on Linux amd64 to launch a verified RustFS 1.1.0 loopback fixture and test real requests. The default test suite uses no server or credentials.

## Project Snapshot refs

Use `project-push --from SNAPSHOT --branch NAME [--expect OLD_SNAPSHOT]` in a Project. The remote keeps Project refs in a separate namespace keyed by exact Project UUID. Publication uses a verified native object bank and accepts only preservation or fast-forward of exact selected Snapshot ancestry. Use `project-clone --project PROJECT_UUID --branch NAME --into NEW_DIRECTORY [--reference NAME]` to restore; the remote Project and Snapshot IDs must match the canonical Project descriptor and complete native closure before a destination becomes ready.

The Project profile writes missing native objects independently, then a deterministic inventory/header and one conditional named-ref update. A prior Project receipt can skip re-downloading one exact object only when the same immutable provider version, ETag and length are still present. Without a matching witness the actual bytes must be read back and compared; ETags are not treated as Ravel content digests. The provider namespace is trusted to honor conditional writes and report version metadata accurately. A clone independently verifies every fetched logical object and the exact Snapshot closure. Old whole-archive refs remain readable and may migrate at the same verified Snapshot; their old archives are not removed. No signature key or runtime state goes into the remote.

The previous 64 MiB limit on an entire Project archive no longer applies to the bank profile. Project Blobs above 64 MiB and up to 512 MiB transfer through immutable 8 MiB parts in a separate namespace. A version-2 descriptor records their exact order; the native Blob ID and byte length stay unchanged. Prior part witnesses let an aligned single-part edit upload only the changed part and new metadata. Every restored part is checked, and the complete reassembled Blob must match its native identity before any Project destination is published. Project and selected-component restores authenticate each part before feeding one bounded reader directly into provisional native Blob storage. There is no extra whole-Blob transfer file. The final native length and identity are still checked separately; missing or corrupt trailing parts and a wrong complete Blob ID publish no Blob. The full Project restore always stages private verified state before exposing the destination. This is Ravel-level segmentation, not S3 Multipart Upload, and interrupted writes can leave unreferenced immutable parts. Existing v1 Project descriptors remain readable; older clients cannot read segmented descriptors. Aggregate Project budgets and the private destination-volume staging requirement remain. For provider protocol details, see [AWS conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html) and [S3 object entity tags](https://docs.aws.amazon.com/AmazonS3/latest/API/API_Object.html).

### Recover one component

`project-clone-component --project PROJECT_UUID --branch NAME --component NAME --into NEW_DIRECTORY` restores one named component from the exact published Snapshot. It checks the pinned Commit, its complete native ancestry and Trees, and each selected Blob (including segmented Blobs). It reads the Project ref and bank descriptor but does not fetch sibling payloads. The new standalone repository retains the original repository UUID and uses its own private pool; no sibling workspace or Project state is installed. This is not a thin working tree or a full Project restore. Legacy archive-only refs require migration before selection works.

On RustFS 1.1.0 loopback, a selected two-commit application restored 467 logical object bytes with a separately pinned 64 MiB asset component present. Selecting the asset restored 67,109,093 object bytes, including its segmented Blob, from independent storage after both original repositories were moved offline. Full Project object payload was 67,109,560 bytes. These figures exclude descriptor and transport overhead. A separate missing-sibling test restored the independent component, refused selection of the affected component, and refused the full Project.

### Bounded parallel immutable confirmation

Repository push confirms up to eight objects concurrently with at most 16 MiB of local payload in a regular batch. Larger objects use a singleton batch and retain the earlier individual transfer bound. Each object is still checked byte-for-byte; missing objects are written with conditional create and independently read back. A failed batch may leave only immutable staging objects. The conditional ref update runs only after every batch verifies. Standalone repository objects are never weakened to existence-only or ETag-only checks. The Project object-bank policy above additionally supports matching previously verified immutable version witnesses.

`RAVEL_S3_MEASURE=1 bash scripts/qualify-s3.sh` adds an interleaved scalar-vs-eight measurement to the real RustFS fixture. In three debug-build Linux x86_64 loopback pairs, 192 independent 4 KiB objects took 699–1,325 ms for scalar create/confirm and 252–269 ms for eight-wide (2.6–4.9× by pairs). Warm exact verification took 140–151 ms scalar and 72–97 ms eight-wide. This is a confirmation-only receipt, not a full push or WAN SLA; raw timings are in S3_CONFIRMATION_RESULTS.csv. Real transport tests also cover a 51-object initial push, a zero-upload same-head reconciliation, and a 27-record incremental push whose clone verifies every file.

Fetch and clone also open up to eight independent pending object requests concurrently. The response headers determine body grouping before allocation; they do not require separate HEAD requests. Bodies share a 16 MiB window or run alone when oversized for that group. An independently verified local base closure is still excluded from fetch. All bytes pass native identity and full exact closure checks before any inactive ref is published. In three rotated RustFS loopback pairs for 192 independent 64 KiB objects, download plus exact identity verification took 158–210 ms at width one versus 85–105 ms at width eight. The benchmark excludes SQLite ref handling and local durable object installation; raw rows in S3_FETCH_RESULTS.csv.

A loopback RustFS 1.1.0 fixture published a **72 MiB native Project** with 75,497,929 object bytes uploaded and read back. One small follow-up uploaded **582 object bytes** and read back 582; eight retained objects were re-confirmed by their prior provider versions. These counts exclude ref/descriptor traffic and request headers. The independent clone, with the original repository moved away, verified all six exact 12 MiB files, the update and the earlier Snapshot. [Fixture receipt](../../research/exchange/S3_PROJECT_BANK_RESULTS.csv). This is not a WAN latency claim.

The standalone RustFS 1.1.0 fixture transferred 67,633,334 object bytes for the
initial 64.5 MiB payload and 524,506 for a one-byte edit within the last part
(512 KiB plus changed Commit and Tree). A second push at the same tip uploaded
zero bytes, an incremental fetch retained the old checked-out branch, and both
fresh and incremental local repositories passed deep verification. This is an
upload-volume result, not a claim that push skips reading unchanged parts.

A standalone remote clone uses the same final-directory publication as a
filesystem clone: after native verification and checkout preparation, Linux,
macOS and Windows publish the directory by a no-replace move on the same volume.
The working tree and repository metadata become visible together; a late
occupant stays untouched. This covers interrupted processes, not power loss.

### Selected paths within a published Project component

`ravel remote s3 … project-export-paths --project UUID --branch main --component app --select docs/guide --into NEW_DIRECTORY`
reads a committed bank descriptor, selects the exact published component pin,
and independently verifies the native Commit, its pinned tree and every
selected body. Paths are relative to the component, not its Project mount.
The byte receipt separates the authenticated descriptor from selected
metadata and payload bytes; it omits the small ref response and HTTP overhead.
Large selected Blobs stream verified parts and also check the whole exact
Blob identity; unselected bodies and native history are not fetched.
The complete bounded bank descriptor is still necessary and can dominate
transfer when the inventory is much wider than the selection.

This publishes only a fresh directory after verification. It does not create
a checkout, attach a remote, recurse into other components or certify omitted
data. A legacy archive ref must first be republished at the same Snapshot
using the ordinary object-bank path. Missing or damaged selected bytes leave
no visible partial directory; an existing destination is never replaced.

## Verify and resume segmented Project downloads

On Unix, add `--resume-dir PRIVATE_DIRECTORY` to
`remote s3 ... project-clone` to retain verified segmented parts across an
interruption. Use a fresh path or the same private, owner-only directory
from the original attempt, separate from the new Project destination.
The stage pins the remote UUID, Project UUID, exact Snapshot and bank.
A moved ref cannot silently resume into a different bank. Ordinary
non-resuming clone remains unchanged, and legacy archive-only refs
cannot use this option.

The receiver still fetches and verifies the ref and bank descriptor.
Every saved part is rechecked for its exact length and Blob identity
before reuse; each reconstructed native Blob and the whole Project
closure are checked separately. Missing or corrupt parts cannot publish
a partial destination. A wrong, unknown or damaged resume directory
refuses rather than accepting its contents. A competing writer cannot
share the stage lease.

The stage retains up to 64 part files and 512 MiB of part data. Beyond
that cap, remaining uncached portions are fetched normally without
saving them. Successful restoration leaves the explicit cache in
place. It is not an offline Project clone, provider integrity survey,
or cleanup command. Reported fetched and reused bytes cover segmented
parts only and include reuse of identical portions in the same restore.

### Raw selected bodies stream into the private export

Both standalone and Project selected-path export now verify ordinary raw
Blobs while streaming into the unpublished destination file. They check
the full response length and transfer budget before consuming the body,
then check the native Blob identity and exact EOF before the directory
can become visible. A present bad raw response cannot fall back to
segments. Project selection still checks the exact descriptor length and
the same published component pin; segmented reads are unchanged.

Six rotated fresh-process pairs for each path on local RustFS 1.1.0 and
ext4 matched all logical byte receipts and independently checked
every resulting file digest after the source repositories were removed:

| Export | Raw selected bytes | Median peak RSS, buffered → streamed | Median wall |
| --- | ---: | ---: | ---: |
| Repository | 12 MiB | 25.2 → 15.4 MiB | 38 → 41 ms |
| Repository | 63 MiB | 76.1 → 15.4 MiB | 120 → 127 ms |
| Project | 12 MiB | 26.1 → 15.4 MiB | 35 → 28 ms |
| Project | 63 MiB | 77.1 → 15.4 MiB | 370 → 411 ms |

Every listed RSS pair improved; 16 KiB controls stayed at the measured
15.4 MiB process floor. Large Project wall time was slower in five of
six pairs even though median CPU fell 110 → 91 ms. These are process
memory results, not a general latency or WAN claim. A separate 72 MiB
Project fixture validated both sparse export modes on ordinary 12 MiB
files. [Raw receipts](../../research/exchange/S3_SPARSE_RAW_EXT4.csv),
[build pin](../../research/exchange/S3_SPARSE_RAW_EXT4.meta), and
[loopback reproducer](../../../../../../scripts/s3-sparse-memory-holdout.py).

### Wide native Project controls

JSON control bodies below 4 MiB keep the use of the ordinary canonical
buffer. Larger controls are parsed normally and compared byte-for-byte
against canonical serialization emitted through a 32 KiB buffer. The
authenticated descriptor digest, completeness, typed records, path limits,
and selected object bytes remain verified. Noncanonical equivalent JSON,
trailing bytes and malformed shapes are still rejected.

Six interleaved groups on pinned loopback RustFS exported one precise file
from each native Project. At 32,768 unique paths, a 4,589,119-byte descriptor
and 1,671,417 selected native-object bytes were the same in every arm.
Median wall was 91.1→63.9 ms and process CPU 64.3→47.9 ms, each improved
in all six comparisons. Peak process RSS was 28,406→27,820 KiB; this is a
modest end-to-end memory difference, not the parser's isolated savings.
The 64-path control did not enter the new path and was mixed. No speedup is
claimed for smaller inventories, different providers, or WAN transfers.

On the separate descriptor-only fixture at 23.86 MB, peak RSS fell
88,492→65,306 KiB and median decode/validation 106.88→94.84 ms. The shape
fixture excludes HTTP, trees and payload authentication; don't interpret it
as an end-to-end receipt. A direct unbuffered comparison arm recovered
similar memory but had less consistent CPU/latency on RustFS. The
[direct-only control patch](../../research/exchange/S3_WIDE_CONTROL_DIRECT_ONLY.patch)
is retained, not enabled.

[Real RustFS rows](../../research/exchange/S3_WIDE_CONTROL_RUSTFS.csv)
and [binary/provider record](../../research/exchange/S3_WIDE_CONTROL_RUSTFS.meta);
[isolated rows](../../research/exchange/S3_WIDE_CONTROL_SHAPE.csv) and
[fixture/binary hashes](../../research/exchange/S3_WIDE_CONTROL_SHAPE.meta).
Rerun on a disposable loopback provider with
`python3 scripts/s3-wide-descriptor-holdout.py OLD_RAVEL NEW_RAVEL EXT4_SCRATCH`
and optional `--direct DIRECT_RAVEL`. The C helper isolates child RSS from
Python's setup footprint. For shaped controls, build the optimized
`canonical_descriptor_decode_holdout` lib test and run
`python3 scripts/s3-descriptor-decode-holdout.py TEST_BINARY EXT4_SCRATCH`.

### Resume standalone segmented clones

On Unix, `remote s3 … clone --into NEW_REPOSITORY --resume-dir PRIVATE_DIRECTORY`
can retain independently verified parts of standalone Blobs above 64 MiB.
The private stage pins the remote UUID, source repository UUID, exact named
ref head and its generation. It is not interchangeable with a Project stage.
If the ref moves, use a new stage. The original one is not modified or deleted.

Only segmented parts are reused. The remote ref, ordinary records and segment
descriptors are still fetched. Every cached part is checked before reuse, then
the full logical Blob and exact native closure are checked before publishing the
new directory. The ordinary raw-first behavior, payload budgets and no-replace
publication still apply. An invalid cached part refuses rather than skipping
the check. This is not an offline clone or an integrity survey of remote parts.

The same 64-part/512 MiB private budget and single-writer lease as the Project
stage apply. JSON reports fetched and reused segmented part bytes separately
from logical transfer size. There is no automatic cleanup; a successful
restore leaves this explicitly chosen cache in place.

A genuine process exit after two durable parts left no destination. A
fresh clone refused two now-missing fixture parts, a corrupted cache
refused, and retry with both exact parts restored the full Blob and
verified native repository. On pinned RustFS 1.1.0, normal CLI repeat
reused **67,633,152** exact segmented bytes and fetched zero part bytes.
A changed named ref refused the old stage. The same provider test then
rechecked the previous incremental push/fetch and selected export.

### Large ordinary Blobs in standalone clone and fetch

For a standalone raw Blob over the 16 MiB normal batch window (through
the existing 64 MiB raw limit), the native writer now streams the full
response into provisional object storage. The transport no longer also
buffers the complete body. It still checks declared full range, transfer
budget, EOF and the native whole-object identity; a present bad raw
response never falls back to segmented parts. Smaller batched responses
and the segmented resume path are unchanged.

Six alternating Linux/ext4 pairs per fixture on pinned RustFS 1.1.0
matched every logical receipt, independently hashed the entire resulting
file, and deeply verified each repository. On the 63 MiB legacy-size
fixture median measured peak process RSS was **78.35 → 16.22 MiB**,
and wall time **446 → 315 ms** (both lower in all six pairs). The
19.60 MB archive-pair fixture used **33.95 → 16.22 MiB** and **135 → 118 ms**.
The unchanged 16 KiB control stayed near the process memory floor.
A separate real provider test verified exact clone and inactive fetch;
the currently checked-out branch and worktree did not move. These are
loopback measurements, not WAN throughput or physical write claims.

[Raw data](../../research/exchange/S3_RAW_CLONE_EXT4.csv) and
[exact build/corpus digests](../../research/exchange/S3_RAW_CLONE_EXT4.meta).
Reproduce with `python3 scripts/s3-raw-clone-memory-holdout.py OLD NEW CORPUS SCRATCH`
against the disposable RustFS endpoint configured by the existing provider tests.

### Large raw records in Project bank receivers

Full Project and selected-component restoration share the bounded raw
body path. The exact Project descriptor still determines type and declared
length; a missing raw record refuses without trying a segmented substitute.
The private pool receives a record only after its full native identity
verifies, and exact repository/Project closure guards still precede
directory publication. The 16 MiB batch boundary remains unchanged.

A pinned RustFS 1.1.0 real fixture verified full Project and selected
component restores in addition to standalone clone and inactive fetch.
In six paired ext4 repeats per scope, a 63 MiB raw body used median
**77.70 → 16.67 MiB** peak process RSS for full Project restore and
**79.71 → 16.91 MiB** for component restore. Whole-Project wall time was
mixed (379 → 361 ms, 3/6 lower); selected component wall was **269 → 195 ms**
(5/6). Both scopes also reduced peak memory on the 19.60 MB asset.
All output digests, logical receipts and independent deep/materialization
checks agreed. Small ordinary bodies still use bounded parallel buffering.
No claim about WAN speed is made.

[Raw paired measurements](../../research/exchange/S3_RAW_PROJECT_EXT4.csv)
and [build and corpus digests](../../research/exchange/S3_RAW_PROJECT_EXT4.meta).
Reproduce with
`python3 scripts/s3-raw-project-memory-holdout.py OLD NEW CORPUS SCRATCH`
against the pinned disposable RustFS fixture.

### Direct private restore for one native repository

When the entire selected Snapshots' ancestry contains one native repository,
a full S3 Project clone fills that repository's final private pool directly.
It verifies the exact typed descriptor closure and every pinned commit/tree
pair before marking the Project ready and publishing the directory without
replacement. This does not change the provider format, recorded content or
segmented resume policy. Project history with two or more native repository
identities retains the verified donor-and-copy path and independent pools.

On ext4 and pinned RustFS 1.1.0, the 63 MiB single-repository comparison
accounted **259,168 → 130,120 Linux output blocks** in all six complete pairs
after raw streaming was already enabled. A prior single-repository cohort
reported the same block counts. That eliminates one staged payload rewrite;
the counts are process output accounting, not measured physical SSD writes.
The two-repository control delivered identical contents to different final
inodes and accounted **149,200 blocks** in both arms. Every receipt agreed
and every Project passed deep verification before separate materialization.
Time improved in five of six single-repository pairs in each cohort, but
controls varied; the supported result is the write reduction, not a stable
latency multiplier.

[Exact paired rows](../../research/exchange/S3_PROJECT_DIRECT_STAGE_EXT4.csv)
and [build digests](../../research/exchange/S3_PROJECT_DIRECT_STAGE_EXT4.meta).
Reproduce with
`python3 scripts/s3-project-direct-stage-holdout.py OLD NEW CORPUS SCRATCH`
against the disposable provider.

### Checked branch listing batches

Listings keep sorted names and verify each fetched exact ref record.
Multiple names are read in groups of at most eight, while the single-name
path remains scalar. A ref that disappears after List is still skipped,
and an invalid record still refuses the entire result. Listing is not an
atomic cross-ref Snapshot and never changes ref or object state.

Eight alternating round pairs on pinned RustFS 1.1.0 matched every sorted
name and Commit ID. Median complete listing for 32 refs was **30.53→21.65 ms**
and for 256 refs **217.96→117.01 ms** (7/8 pairs faster in both); one ref
was essentially unchanged. The widest cohort includes a slower candidate
outlier in the [raw readings](../../research/exchange/S3_REF_LIST_RUSTFS.csv).
These are loopback results. With the disposable RustFS test variables set,
reproduce with `cargo test --locked --features s3 --lib compare_branch_listing_widths -- --ignored --nocapture`.

### List an explicit Project namespace

`ravel remote s3 --endpoint URL --bucket NAME --prefix PREFIX list --project PROJECT_UUID` lists the sorted
branch names and exact Snapshot heads for that Project only. The JSON
output adds the Project UUID and retains the branch/head shape. Omit the
option for the separate standalone Commit heads. The command performs no
Project discovery, content download, or writes. It validates each Project
ref against the requested UUID; it is not an atomic view across refs.
The RustFS provider test compares Project and standalone listings from
the same endpoint, bucket and prefix.

### Exclusive large objects in a multi-repository restore

On Linux, a multi-repository object-bank restore still downloads and checks
the same remote stream. After the complete typed closure proves a Blob
larger than 16 MiB belongs to exactly one native destination pool, restore
can adopt its already-written file from its own temporary bank. The link
does not replace anything. It is checked again for exact length and complete
native identity, then the temporary name is removed before the Project
becomes ready. If the filesystem cannot link, restore uses the verified copy
path. Source pools and live repositories are never modified. A Blob needed
by two native repositories still gets separate, independently verified files.
The single-repository direct path and remote wire protocol are unchanged.

On six alternating RustFS/ext4 pairs per case, all 60 full restore
receipts and independently materialized bytes matched. Linux reported
**198,360→100,040** output blocks for two disjoint 24 MiB bodies and
**308,976→210,656** for the mixed case with a shared 18 MiB body.
Each write reduction held in all six pairs; wall time improved in five of
six in both cases. Two shared-only controls and a tiny-object control
kept exactly the same output counts and varied in wall time. The shared
files kept different final inodes. These are kernel counters on the local
test, not a claim about SSD writes or WAN latency.

A two-phase direct network-routing alternative reduced bytes but slowed
the all-shared case, so it was not enabled. The admitted path instead
retains the original network order. It passed collision, corrupt staged
bytes, exact native inventory, and real provider segmented restore/resume
checks. [Admitted runs](../../research/exchange/S3_PROJECT_POOL_HANDOFF.csv);
[earlier route V1](../../research/exchange/S3_PROJECT_EXCLUSIVE_ROUTE_V1.csv),
[V2](../../research/exchange/S3_PROJECT_EXCLUSIVE_ROUTE_V2.csv), and
[held V2 patch](../../research/exchange/S3_PROJECT_EXCLUSIVE_ROUTE_V2.patch).

Reproduce with `scripts/s3-project-direct-stage-holdout.py OLD NEW CORPUS EXT4_SCRATCH --exclusive-matrix`
against an isolated compatible provider. Linux binary SHA-256 values:
`e38e9cfd53eda424cdb8f000eff36cb1545cffe51fc3812fe28b35cbad61b753`
and `311b748307cb314da7e2132d4d8c27de72d1ed9caecdfb1eb76c793c486c9447` (the
measured executable carries a source-specific trial stamp). Corpus hash:
`635dd4916d2a769a0bde6fe03e76e51010af04186e8215a91b524a2b1cb61131`.

### Checked inventory for a selected component

A selected-component clone authenticates the complete descriptor, builds
its typed row index during validation, and verifies the exact Project
header once before opening a destination. It still transfers and verifies
only the selected native closure. Whole Project clone and its resume code
keep their existing path.

In the independent RustFS repeat, all 32 selected-component receipts
matched and independently verified against the same Project. At 384
published Snapshots with a real Git-derived component, process CPU dropped
**25.08→18.23 ms** in all eight pairs; median wall **43.55→38.16 ms**, six
of eight. The four-Snapshot control was essentially flat. Real selected
small and segmented provider cases passed. The wider full-restore
alternative remains [held](../../research/exchange/EXCHANGE_METADATA_HOLD.md).

[Paired observations](../../research/exchange/S3_PROJECT_SELECTED_VERIFY_ONCE.csv).
Run `python3 scripts/s3-project-validate-once-holdout.py OLD NEW RIPGREP_BARE SCRATCH --selected-only`
against a disposable provider. Executable SHA-256:
`13e94c569c9a0a641b483ef658295299680a05419e8f7554f820c80e70b50e65` and
`f1e262094a7a1c972a78f7f95b6ab13bcff5688ff896c464119a0ac4e43f8267`.

### Bind standalone clone, resume or sparse export to an exact head

Use the exact Commit reported by standalone `remote s3 list` as
`--expect-head COMMIT` on `remote s3 clone` or `remote s3 export-paths`.
An already moved ref refuses before fetching payloads or creating
a destination. For clone with `--resume-dir`, a mismatch also refuses
before opening that directory. The normal independent resume
validation still pins its exact observed ref generation and checks
every retained part; a matching Commit is not permission to reuse
an unrelated stage. The default without the flag is unchanged.

The [exact hosted RustFS job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50535212133/job/155930441221)
passed all eight provider tests, including a real moved standalone
head that refused ordinary, resumed and sparse requests with the
older Commit before creating their destination or recovery stage.
The exact new head then restored the segmented payload independently.

For a new Project object or segmented part, conditional PUT now shares the
owned verified body with the exact readback comparison instead of cloning
the complete buffer. An already-present body, HEAD witness, conditional
conflict, byte mismatch and Project ref CAS keep the existing behavior.
This does not transfer fewer bytes or change part size or concurrency.

The Linux [paired setup receipt](../../research/exchange/S3_PROJECT_UPLOAD_SHARED_SETUP.csv)
used bytes from the exact dd9cfe6 compressed build. At 8 MiB, eliminating
the copy reduced median local payload setup from 463.47 to 0.29 microseconds
(16/16 pairs). The 2 MiB case was 44.38 to 0.10 microseconds; the 4 KiB
control was 90 to 30 ns. These are caller-side setup measurements, not
network throughput or total process memory. Empty and 8 MiB round-trips and differing remote bytes were covered
by focused native tests. The [real RustFS lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50538969397/job/155942227327) also passed all eight provider tests, including segmented round-trip and part reuse.

Project upload readback now compares the exact response stream directly
to the retained verified local body, requiring the full declared range
and EOF. In the [paired whole-CLI RustFS test](../../research/exchange/S3_PROJECT_STREAM_READBACK.md),
a fresh 72 MiB Project push went from 589.44 to 522.23 ms median and
42,172 to 34,070 KiB process peak RSS. The small-file control did not show
a comparable memory saving. This does not change the wire format, transfer
counts or order, or authorize a ref without the same complete proof.

For a separately installed stock ZeroS3 provider on loopback,
[Ravel's optional ZeroS3 command adapter](ZEROS3_COMMAND_ADAPTER.md)
runs its documented probe and then uses the same native conditional
S3 exchange. The standard provider requires no ZeroS3 dependency.

### Exact and resumable fetch to an inactive branch

On both filesystem and S3 remotes, `fetch --expect-head COMMIT`
requires the named remote ref to yield that exact Commit before
transferring content. A later move does not change the Commit already
selected. The new destination ref is installed only after native closure
verification, with its absence and inactive status rechecked in the
publication transaction. The active branch, index and working files
are not switched or rewritten.

On Unix, S3 fetch also accepts a separate owner-private
`--resume-dir DIRECTORY` when `--expect-head` is present. Its checked
part cache is tied to the exact remote, source repository, branch, head
and remote generation. It can reuse previously retained parts for the
same observed ref, even if that stage came from clone. Saved parts are
verified by size and exact identity; they never authorize a local ref.
On interruption, the validated immutable objects or pieces already
received may remain, but no tracking ref exposes a partial closure.
An occupied or already-active destination refuses rather than updating
that branch. There is no implicit networking in any ordinary command.

Focused native qualification cut an actual receiver process after its
second durable part. Retry published the exact verified tracking ref,
leaving the active branch unset and a local untracked file unchanged.
Wrong-head refusal did not create the stage. The real RustFS lane also
exercises reusing an already populated exact stage through the CLI. The
local real-provider attempt exhausted fixture space before the new
fetch case; use the independent hosted provider result for that case.

The [exact hosted RustFS job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50563155875/job/156018062052)
passed the CLI fetch case: 67,633,152 bytes of previously verified
segments were reused with zero part body bytes fetched. The active
branch and local file remained unchanged. Metadata requests still run.

### Independent artifact exchange

On an explicitly initialized remote prefix, use `remote s3 … artifact-push
ARTIFACT_ID [--project]` and `remote s3 … artifact-fetch ARTIFACT_ID --into
NEW_DIR`. Upload publishes an immutable content manifest only after all
native artifact bodies are verified and their bounded S3 parts confirmed.
Shared bodies and matching parts are reused; a repeat uploads no matching
payload bodies, but may read them to reconfirm. Fetch needs no local repository or Run. It verifies the
manifest, each requested part, and reconstructed native Blob identities
before publishing the new directory. Bodies and paths are bounded by the
ordinary artifact limits, including a 512 MiB aggregate logical byte limit.
An existing target is not replaced. Uploads confirm bounded batches
before writing the descriptor. The descriptor envelope is four times the
native manifest-byte budget because it also includes a separate Blob and
part inventory. Older readers may refuse wider descriptors. See the
[wide Rustdoc qualification](../../research/exchange/S3_WIDE_RUSTDOC_ARTIFACT.md).

Only output content is exchanged. This does not import source history,
a Run, a signature, cache authority, protected qualification, or a
deployment/ref change. No command discovers arbitrary remote artifacts or
fetches artifact bytes implicitly.

The [OCI Distribution Specification](https://specs.opencontainers.org/distribution-spec/)
and [Git LFS basic transfer](https://github.com/git-lfs/git-lfs/blob/main/docs/api/basic-transfers.md)
are useful precedents for separating content addressing from the metadata that
publishes it. This is Ravel's native S3 layout, not OCI registry or Git LFS interoperability.

### Independent static release archive transfer

Use `remote s3 … release-push ARCHIVE --expect ARCHIVE_ID` to publish an
already verified static release archive and
`remote s3 … release-fetch ARCHIVE_ID --into NEW_DIR` to recover it. The
release ID anchors the canonical reproduction manifest before any bulk
download. Whole source-archive bytes, output bytes, modes and layout are
checked, and content parts share the existing immutable S3 namespace.
Exact retries upload no matching parts and may read them to reconfirm.

The remote descriptor is published last. Recovery re-verifies the native
source and output archive before publishing the new directory. The transfer
has the ordinary 2 GiB aggregate S3 budget and does not move refs, publish a
Run record, grant release authority, or start a route. No credentials or
backend environment settings are added to a static release archive.

For a wide archive, explicitly pass `--artifact-budget BYTES` on both
`release-push` and `release-fetch`. The receiver admits the exact logical
inventory before requesting output parts. This does not raise the separate
S3 operation budget. A 33,555,012-byte logical release passed recovery and
tamper refusal against the isolated stock ZeroS3 fixture with the sender
removed. Default readers and a budget one byte short refused it.

### Recover release outputs without the source capsule

Run `remote s3 … release-fetch-outputs ARCHIVE_ID --artifact ARTIFACT_ID
--select FILE --into NEW_DIR` to recover only named output paths. Repeat
`--select`, or omit it to recover that artifact's complete output tree.
The exact archive ID anchors the whole canonical descriptor. The receiver
admits only the selected logical bytes under its independent budget
(`--artifact-budget BYTES`, 32 MiB by default), then reads only the
required immutable bodies. This works with flat and content-bank releases;
matching selected paths with different modes still share one transferred
body. No source is downloaded or validated, and the receipt explicitly
reports `source_verified: false`. No Runtime, refs or release authority
are imported.

### Explicit wide-Blob prefixes

`remote s3 ... init --wide-blobs` reserves a new prefix with a newer reader
boundary. A single Blob can use the existing total transfer budget instead
of the legacy 512 MiB per-Blob fence. The total logical bytes of the full
operation remain bounded, and every 8 MiB part and reconstructed native
Blob is verified. Existing prefixes and clients retain their original
contract; older clients refuse the new prefix marker rather than seeing a
partial inventory. Initialization never converts an existing prefix.
Consecutive identical parts can replay the same verified in-process buffer
while retaining their full logical byte charges.


### Verified ranges from a segmented repository Blob

`remote s3 … blob-layout BLOB_ID` pins a layout only after all part
identities and the complete native Blob ID verify. With `--local-proof`,
Ravel compares the descriptor with the locally verified exact Blob
instead of downloading the remote bodies. The latter does not claim
those remote bodies are currently available.

Use the independently obtained receipt's layout ID with
`remote s3 … blob-range BLOB_ID --expect-layout ID --offset N
--length N --into NEW`. The reader authenticates the complete touched
parts and atomically publishes only the requested bytes. It checks the
range and the complete part-read budget before reading any bodies. It
does not verify a branch or rehash untouched portions of the Blob.
Ordinary native reads never perform this network operation implicitly.

A real S3-compatible fixture read 17 exact bytes across a part boundary
using two 8 MiB parts out of a 64 MiB + 137 byte Blob. It refused a wrong
layout, an out-of-range request, and a one-byte-short budget. A damaged
final part blocked whole verification and reads of that part, but did
not block reads of two intact pinned parts or a separate local proof.

### Narrow reads with a pinned range witness

For repeated narrow reads, an operator with an exact local Blob can run
`remote s3 … blob-range-witness BLOB --into WITNESS`. Creation verifies
the complete local Blob and compares its existing remote part layout
without reading remote part bodies. Keep the reported witness and layout
IDs independently of the provider.

Pass `--witness WITNESS --expect-witness ID` to `blob-range` to use 64 KiB
verification windows. Ravel checks the exact witness, admits the body-byte
budget, then makes one contiguous range request per touched S3 part. Each
window is checked before output publication. Providers must return the
exact bounded range rather than falling back to a complete GET.
The [S3 GetObject contract](https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html)
allows one byte range per request. Existing whole-part reads and wire
formats are unchanged.

### Branch pages on large prefixes

`remote s3 ... list --limit 128` returns checked branch heads and a
`next_after` key (null at the end). Pass that key with `--after` and the
same configuration, optional `--scope release` or `--project UUID` on the
next call. A scope selects descendants such as `release/2026`, not
`release` or `releases/2026`. Pages keep at most one extra key and GET
only their selected refs. They scan that prefix's listing because provider
ordering is not universal. A page is not a snapshot: a deletion can leave
fewer rows, and refs inserted behind the cursor require restarting. Ordinary
unpaged listing and direct named `head` lookup are unchanged.


`artifact-fetch ID --select FILE --into NEW` verifies the complete
descriptor and downloads only the exact requested file bodies. Repeat
`--select` for more files. The receipt relates a new projection identity
to the original content ID; it confers no Run or deployment authority.
Unrelated payloads are not fetched or declared verified.

### Resume immutable output downloads

On Unix, `artifact-fetch`, `release-fetch`, and `release-fetch-outputs`
accept `--resume-dir PRIVATE_DIRECTORY`. The directory binds to the
exact remote, output kind, and immutable ID. It retains at most 512 MiB
of verified parts. After interruption or failure, the receiver reads the
descriptor again and independently rechecks any cached part used.
Operation budgets still charge logical output, rather than only cache
misses. A cache does not grant Run, source, or deployment authority.

Complete release and selective output reads of the same exact archive
can share verified bytes. On an isolated endpoint, a full restore
replayed a retained verified source part after the corresponding remote
part was damaged; a fresh full restore still failed. An independent
selected recovery transferred zero body bytes from the warmed stage.

Artifact fetch and selected release-output fetch stream into an unpublished
destination tree. Each Blob is verified against its native identity before
the tree is installed. This avoids a second complete local body pool even
for an output file larger than 512 MiB. Paths with identical content remain
independent files and keep their own modes. The logical-byte budget still
counts every output path; passing it does not reserve destination disk
space. An explicitly requested resume directory may retain separate verified
parts within its own cache limit.

A separate dense holdout transferred a single 544,122,880-byte native
Rust toolchain tar, all of it unique upload bytes, through real RustFS.
The receiver had no original sender path and matched the independently
recorded file SHA-256. One-byte-short push and fetch budgets refused.
The [receipt](../../research/exchange/S3_DENSE_TOOLCHAIN_ARTIFACT.json)
records per-client timing and memory for this loopback fixture.

Reproduce manually with sufficient disposable disk space:
`bash scripts/qualify-s3.sh --fixture-command bash scripts/s3-wide-artifact-holdout.sh
RAVEL TOOLCHAIN_DIRECTORY SCRATCH_DIRECTORY`. The normal CI fixture is unchanged.

### Standalone repository transfer budgets

Standalone `remote s3 push`, `fetch`, `clone`, and `pull` accept
`--byte-budget BYTES`. The transfer's default remains 2 GiB; this
override does not raise the remote's per-Blob profile, change its wire
format, or affect Project, release, and artifact admission. Raw response
lengths are admitted before consuming the batch bodies; segmented Blobs
charge all decoded bytes before downloading parts, even when parts repeat.

A [disposable RustFS 1.1.0 fixture](../../research/exchange/S3_REPOSITORY_WIDE_BUDGET_RUSTFS.json)
pushed an exact QOI-derived Commit with one 2 GiB Blob. The verified
fetch needed 2,147,484,318 logical bytes and the full clone needed
2,150,449,858. An explicit budget admitted both, and the independent
pull and clone materialized identical files with the original native
source offline. Default and undersized budgets left the checked refs
and fresh destination unchanged. Reproduce with
`scripts/s3-repository-wide-budget-holdout.sh` on a disposable loopback
provider.

### Independent Project exchange budgets

`project-push`, `project-fetch`, `project-clone` and
`project-clone-component` accept `--byte-budget BYTES` for decoded native
objects. The ordinary 2 GiB default and the remote's individual Blob
profile are unchanged. Full receivers admit the whole bank; a selected
component admits only its verified closure after bounded descriptor
validation. The legacy Project archive path does not silently accept an
unsupported budget override. Fetch still changes only its tracking ref.

On disposable RustFS 1.1.0, exact two-owner Ravel and QOI history plus a
2 GiB app Blob produced a 2,232,000,607-byte Project. Push, whole restore,
tracking-only incremental fetch and selected restore passed with explicit
budgets, and the app bytes matched with both sources offline. QOI-only
restore and its single-header export still worked at defaults. Smaller
scopes refused without publishing; the large Blob fixture repeats bytes
and is not a network throughput benchmark.
[Exact receipt](../../research/exchange/S3_PROJECT_WIDE_BUDGET_RUSTFS.json).

### Paged Project object catalogs

Use `project-push --paged-bank` for a new publication that exceeds the
ordinary 131,072-row catalog or needs selective control reads. Later pushes
continue the existing paged layout. Older readers refuse the new bank;
ordinary banks retain their wire format. The catalog is bounded separately
from decoded object transfer, and each page is verified before use. Global
verification is still required for whole-bank operations. A single-component
path export reads only the pages it reaches, and never fetches unrelated
component object bodies.

A real RustFS test restored a 132,003-object Project with a 131,073-Commit
controlled history and real QOI. The exact QOI header used 278,923 control
bytes instead of reading the full 18,678,272-byte catalog, 98.5% less.
A [second real provider test](../../research/exchange/S3_PROJECT_PAGED_TRANSITION_RUSTFS.json)
advanced a regular Ravel/QOI bank to paged form with a segmented 72 MiB
Blob, then restored and tracked the exact new Snapshot. The
[wide receipt](../../research/exchange/S3_PROJECT_PAGED_BANK_RUSTFS.json)
and [design study](../../research/exchange/S3_PAGED_PROJECT_MODEL.md)
separate control traffic from payload and modeled results.

Selected component clone admits each exact typed record once as it discovers
the reachable graph. It reserves declared bytes before fetching metadata
and checks the stored graph independently. A tree with many references to
the same objects no longer hits a separate raw-edge ceiling. The decoder,
typed catalog limits and independent byte budget still apply.
The wide test preserved a graph with 1,024,257 edges, and
[real RustFS](../../research/exchange/S3_BUDGETED_COMPONENT_RUSTFS.json)
verified a paged Project transition and exact component checkout.

Exact composed paths now share the lazy catalog across their selected
mounts. A [two-mount RustFS export](../../research/exchange/S3_PAGED_COMPOSED_PATHS_RUSTFS.json)
read 72,082 bytes of a 340,517-byte catalog and matched both selected
files. Whole-component workspace exports retain the complete-catalog check.

### Direct packed component receiver

Add `--packed` to `project-clone-component` to stream checked raw or
segmented Blob bodies directly into the fresh repository's packed
catalog. Substantial decoded metadata uses grouped storage; small ones
retain ordinary metadata. The receiver independently verifies its full
pinned closure before publishing a ref and exposing the new directory.
Older readers cannot open the resulting packed profile. Remote wire
formats and the ordinary receiver are unchanged.

The [RustFS Ravel/QOI application holdout](../../research/exchange/S3_PACKED_COMPONENT_RAVEL_QOI.json)
restored 8,152 exact objects and reduced allocated receiver bytes from
179.1 MB to 103.9 MB. The 72 MiB segmented file and all closure receipts
matched with the originals offline. The other component remained
independent. These are storage figures for one real history with a
deliberately compressible large file, not a general latency result.

A selected receiver rotates at the same native limits as full Project
recovery. Use `--pack-target-bytes` with `--packed` to place smaller packs
without rejecting any individually admissible Blob. The first pack remains
in `packed_storage.pack`; any remaining packs appear in
`packed_storage.additional_packs`. An [exact RustFS component holdout](../../research/exchange/S3_PACKED_SELECTED_PLACEMENT_RUSTFS.json)
matched the ordinary receiver with the source Project offline, including
a 72 MiB Blob placed in its own pack.

An exact selected component can also reuse checked segmented parts:
add `--expect-snapshot ID --resume-dir PRIVATE_DIRECTORY`. Either plain
or packed output uses the same exact Project-bank binding; the stage
must be independent of the destination. It rechecks saved lengths and
identities and never grants authority to install an incorrect part.
Metadata and ordinary objects are still fetched as needed. This resume
directory currently requires Unix.

In the actual RustFS integration, the cold restore fetched nine parts.
A packed retry refused a damaged cached part without creating a
destination. After the test removed that part from its own disposable
stage, the retry reused 64 MiB and fetched the missing 20 bytes.

A full component's historical Gitlinks are exact independent pins.
The ordinary S3 receiver compares the provisional metadata inventory
before downloading bodies, then checks Gitlink length and identity in
the complete private repository, before publishing. It never opens
the referenced Git repository. A fixture with a Gitlink removed at
the current tip verified both ordinary and packed restore offline.

### Page only the selected component's catalog

The optional `project-clone-component --sparse-catalog` reads and caches
only authenticated catalog pages reached from the component's pinned
Commit. Its output still contains the entire selected native closure
and works offline; this is not [Git's on-demand partial clone](https://git-scm.com/docs/partial-clone).
Missing selected pages fail closed. An independent missing sibling
page cannot block this scoped restore, but still blocks a whole restore.
Ordinary nonpaged banks use their existing complete control object.
The default still batches the whole catalog for large selections.

In the [RustFS cohort](../../research/exchange/S3_SPARSE_COMPONENT_RUSTFS.json),
a three-object native component containing the real QOI header needed
82,908 of 1,352,447 catalog bytes, with identical packed output. Selecting
the complete 928-object real QOI history needed 1,309,150 bytes instead;
widely spread object IDs can touch almost every page.

### Read an immutable Project bank from a ref-free mirror

`project-bank-pin --project UUID --expect-snapshot ID` captures the
authenticated immutable bank named by a source ref. On a mirror,
`project-clone` and `project-clone-component` accept that exact
`--bank ID --expect-snapshot ID` pair with the Project UUID. They
read no source ref, request no write probe, and verify the bank
header and full chosen native closure before local publication.
The pin grants no remote write or protected promotion authority.

In the [independent Garage mirror](../../research/exchange/S3_REF_FREE_PROJECT_MIRROR_GARAGE.json),
the operator fixture copied the immutable objects and remote marker
from RustFS but **no Project refs**. Garage lacked required conditional
writes. Ravel still restored the whole two-component Project (including
an exact 72 MiB segmented file) and a separate packed QOI component.
A wrong Snapshot or missing page left no destination. This is
read-only recovery, not mutable replication or privileged mirror setup.

### Compact authenticated catalog pages

`project-push --compact-catalog` opts into bounded compression while
retaining the existing page ranges and independent per-page identity.
An exact already-published Snapshot may be upgraded through a guarded
ref write; ordinary repeats preserve the new layout. Readers verify
encoded length, frame, decoded length, canonical rows and exact
component closure. Older readers reject the new root marker. Ordinary
and uncompressed paged layouts remain supported.

On the [RustFS Project](../../research/exchange/S3_COMPACT_CATALOG_RUSTFS.json)
with a long component and the real QOI history, 256 pages used 565,526
encoded catalog bytes instead of 1,351,678. The exact Snapshot upgrade
uploaded no object bodies, and packed QOI recovery used 548,872 catalog
bytes instead of 1,308,381. Whole restore verified all 9,123 objects
with source offline. These are control-byte results, not latency claims.

The same [ref-free Garage fixture with compact pages](../../research/exchange/S3_REF_FREE_COMPACT_PROJECT_GARAGE.json)
also recovered the entire Project and the packed QOI component. This
tiny bank's selected receipt used 3,618 catalog bytes rather than the
plain layout's 3,557; compact framing is not a universal size win.

The real [QEMU and QOI recovery](../../research/exchange/S3_QEMU_QOI_REAL_RECOVERY.json)
published 328,390 objects (6.73 GB decoded) into an independent RustFS bank.
Three QEMU paths used 1.53 MB of the 46.74 MB catalog; two composed paths
used 1.17 MB. With the source Project offline, the full QEMU component
recovered all 327,462 native objects and matched its exact tip, all 13
current Gitlink pins and the original VERSION file. This did not restore
the entire two-component Project. [Reproducer](../../../../../../scripts/s3-project-real-history-path-holdout.sh).

### Direct packed recovery of an entire Project

Use `project-clone --packed --expect-snapshot ID` from an object-bank ref
or add `--bank ID` for an immutable mirror. Ravel streams directly into
new packed repository pools, checks each exact owner closure and the union
against the pinned bank, then publishes the Project once. Historical
Snapshots, component identities and pins remain exact; no runtime Runs
or authority are synthesized.

This avoids the ordinary temporary loose donor pool. Owners remain
independent: a body shared by two repositories still counts toward each
owner's installation budget and can be read twice. A bank containing
only metadata uses the ordinary storage when full packing is not needed.
Older readers refuse repositories that need a newer physical layout.
The ordinary restore and remote bank formats are unchanged.

[Real Ravel and QOI holdouts](../../research/exchange/S3_PACKED_WHOLE_PROJECT.jsonl):
on independent RustFS, both modes recovered the same 9,948 objects,
two historical Snapshots and a 72 MiB segmented body with the sender
offline. Allocated repository storage was 202.8 MB ordinary versus
110.1 MB packed. The single loopback timing pair is a mechanism check,
not a general speed claim. On an independent ref-free Garage mirror,
packed whole recovery also verified 75,516,242 decoded bytes; a wrong
pin and a missing page did not publish a destination.

The [full packed QEMU + QOI holdout](../../research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json)
recovered both independent repositories from a compact RustFS bank with
the original Project offline. Deep verification found all 328,390 objects
and both exact pins. The independent Git control matched all 13 current
QEMU Gitlinks and the recovered workspace paths matched both sources.
The output used 2.14 GB of allocated repository storage for 6.73 GB of
decoded objects. For the same native histories, the compact bank catalog
used 18.01 MB versus 46.74 MB in the earlier plain-catalog run. These
are exact byte results, not end-to-end timing comparisons.

Use `--pack-target-bytes BYTES` to set a soft pack placement target without
reducing the admitted object size. The receiver also rotates on native row
and physical limits. A Blob larger than the soft target gets its own pack
if the native format can represent it. The optional `packed_repositories`
receipt reports the resulting placement. The [RustFS placement holdout](../../research/exchange/S3_PACKED_PROJECT_PLACEMENT_RUSTFS.json)
recovered both exact owners with a 2 MiB target, including a 72 MiB Blob
in its own pack. A [ref-free Garage mirror](../../research/exchange/S3_PACKED_PROJECT_PLACEMENT_GARAGE.json)
also recovered both owners and the selected two-pack component; it refused
an incorrect Snapshot and a missing catalog page. This does not enable
publishing refs on providers without verified conditional writes.

Add `--progress` to the packed whole-Project receiver to write JSON
phases to stderr while stdout remains the normal receipt. Intermediate
object counts and sealed repositories are still private; only
`published` means the destination is visible. A failed transfer never
emits that terminal phase.

### Plan and independently admit release transfer

`remote s3 release-inspect EXACT_ID` validates the pinned manifest and part
inventory without downloading any body. It reports the descriptor bytes,
cold payload and part requests, distinct part bytes, and whether the stated
transfer budget fits. It is not a verified restore or a publication grant.

Set `--transfer-byte-budget BYTES` independently on release push, full fetch,
or selected output fetch. The default remains 2 GiB. Selective fetch charges
only its distinct chosen bodies, not the entire release. Sealed source wire,
decoded bytes and objects, logical artifacts, and retry cache retain their
own admissions. `--packed-source` can verify a full upload or download using
temporary packed source pools without changing the delivered archive bytes.

The [RustFS release holdout](../../research/deployment/S3_RELEASE_INDEPENDENT_TRANSFER_RUSTFS.json)
restored one exact 82-byte output under an 82-byte transfer budget while
full restore correctly refused that budget. A separately admitted full fetch
matched the original archive byte-for-byte and verified the historical
72 MiB source file offline. Geometry beyond 2 GiB was checked without
transferring a multi-gigabyte release.

### Restore source independently of release outputs

`remote s3 release-fetch-source EXACT_ID --into NEW_PROJECT --packed-source`
streams only the sealed source into a fresh Project. It verifies the source
seal, native closure and recorded pipeline before publication, without
creating a local release archive or retrieving artifact bodies. It does not
validate the full release or grant deployment authority. Omit `--packed-source`
for ordinary storage. Source and transfer admissions still apply; an optional
private resume directory can reuse previously checked source parts.

On the [RustFS source-only holdout](../../research/deployment/S3_RELEASE_SOURCE_ONLY_RUSTFS.json)
the full fetch refused a missing output while source-only recovery verified
both owners and the retained 72 MiB input exactly. The first receive fetched
two source parts; its retry reused both and did not fetch a body part.

### Size the verified retry cache for large restores

Set `--resume-byte-budget BYTES` alongside `--resume-dir` on resumable
repository, Project, release or artifact downloads. The default remains
512 MiB and 64 records. A wider cache admits at least one record per 8
MiB of the new budget, with the default 64-record floor. Both bytes and
entry count are checked; excess new parts are still verified and consumed
but not retained. Opening an existing cache with too small a budget
refuses without erasing it. To continue, repeat the wider budget or use a
new empty cache. Owner/Pin checks, full object verification and independent
transfer byte limits are unchanged. Creating and extending a private cache still requires Unix.

In [the RustFS holdout](../../../../../../scripts/s3-wide-resume-cache-holdout.sh),
a 603,979,776-byte Blob occupied 72 distinct parts. The default cache
kept 64. A widened retry reused those 64 and fetched 8; the next retry
reused all 72 and fetched no Blob-part bytes (remote metadata still
checked). All three clones independently verified the same exact bytes
and Commit with the native sender offline; shrinking the cache by one
byte refused. This is recovery efficiency, not added transfer authority.

### Use an existing checked cache as a portable seed

On a supported resumable fetch or clone, combine `--resume-dir PATH`
with `--resume-read-only`. Point it to an existing cache exported from
the same exact repository ref and generation, Project Snapshot and bank,
or immutable output. Ravel checks the existing owner marker and the size
and identity of every reused part. It fetches missing parts from the
explicit S3 source without keeping them in the seed. No lease, owner
marker, partial file, or cleanup is created in the seed directory.
The receiver and seed directories must remain independent.

This also permits using a seed on Windows without promising writable
Windows staging. The explicit provider can still be needed for
metadata, verification and missing bytes. It is not an offline remote
or permission to trust a different generation. A wrong owner or damaged
saved part refuses rather than silently treating it as verified.

A real RustFS clone reused eight parts (58,720,293 bytes) from a
read-only incomplete seed, fetched one missing 8 MiB part, and
deep-verified the cloned Commit with the native sender offline. Every
seed file and its name stayed unchanged. The Windows GNU all-target
cross-check passed, and the [native Windows seed lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50682503913/job/156391077836) passed the local
seed contract, not provider networking.
[Exact provider receipt](../../research/exchange/S3_READ_ONLY_SEED_RUSTFS.json).

### Portable artifact backups without a Runtime

Use the independently saved backup ID from `pipeline backup-artifact-pins`
or `project rollout backup-artifacts`. At an initialized S3 prefix:

```sh
ravel remote s3 ... pin-backup-push BACKUP_DIR --expect BACKUP_ID
ravel remote s3 ... pin-backup-inspect BACKUP_ID
ravel remote s3 ... pin-backup-fetch BACKUP_ID --into NEW_DIR
ravel pipeline recover-artifact-pin NEW_DIR --pin NAME \
  --expect-backup BACKUP_ID --expect-artifact ARTIFACT_ID --into RECOVERED
```

This transfers one canonical manifest and one verified native pack. It
does not copy source, publish a ref, need a live Runtime, or create
approval evidence. The descriptor is exposed only after the complete
pack identity and all immutable parts are confirmed. Fetch independently
checks the exact manifest, every part and the complete pack before
publishing a fresh directory. Use `--artifact-budget` for distinct logical
artifact bytes and `--transfer-byte-budget` for the encoded pack plus
manifest. The budgets are separate and applied before body transfer.
Fetch retrieves the entire archive; selective recovery happens afterward.

The [real RustFS holdout](../../research/exchange/S3_PORTABLE_PIN_BACKUP.jsonl)
backed up a 34.9 MB Ravel executable and exact QOI image. The five-part
archive was recovered after hiding the original Runtime and local backup.
A second Runtime's identical archive uploaded no new body bytes. Garage
2.6.0 refused initialization because the conditional-write prerequisite
did not hold in that fixture; the existing explicit read-only mirror lane
is separate.


Inspect reads only the pinned descriptor and reports declared part counts,
logical bytes, encoded bytes and how they compare to both budgets. It
does not verify or retrieve the pack. With fetch, an explicit
`--resume-dir PRIVATE_DIR` can save verified parts on Unix. The stage
binds the exact remote and backup ID and is separate from the destination.
`--resume-byte-budget` limits retained parts, not logical or encoded
admission. `--resume-read-only` reuses a matching existing seed without
creating a writer lease; missing parts are verified from the provider.
A resumed transfer still checks the complete pack before publication.

The [resumption holdout](../../research/exchange/S3_PORTABLE_PIN_RESUME.jsonl)
cut a process after linking its first verified part, then recovered with
one reuse and one GET. A second cut just before publication recovered
with two cached parts and no GETs. The real executable and QOI replay
used all five verified parts without fetching payload bytes or modifying
the read-only seed.

#### Sparse file recovery from an offsite pin backup

`ravel remote s3 … pin-backup-project BACKUP --pin NAME
--expect-artifact ARTIFACT --select FILE --into NEW` downloads the
checked parts containing the pack header, index, and selected records.
Repeat `--select` for exact literal files. No complete temporary pack,
Runtime, Run, or release authority is created. The receipt separates
logical output bytes, transferred verified part bytes, and descriptor
bytes; it explicitly does not certify the whole pack.

The verified backup ID binds the manifest and exact original artifact.
The native index locates record offsets, as in [Git's indexed-pack
precedent](https://git-scm.com/docs/gitformat-pack), but it does not
replace content verification. Every requested part must match its
Ravel content ID, and each selected Blob is verified again against the
pinned artifact. The verifier does not rely on [S3
ETags](https://docs.aws.amazon.com/AmazonS3/latest/API/API_Object.html)
as strong content identities. A corrupt selected part or a too-small
budget leaves no destination. Other parts may remain offline.

The logical budget admits the selected output paths including repeated
occurrences. The transfer budget charges the manifest plus the actual
verified encoded part bytes obtained; descriptor overhead is reported
separately. The reader retains at most two checked parts at a time.
Use `pin-backup-fetch` to perform a whole-archive restore.

The [real Ravel holdout](../../research/exchange/S3_PIN_BACKUP_PROJECTION_RAVEL.json)
selected a 12-byte landing page from an offsite 148.59 MB logical artifact.
On RustFS, it requested two verified parts and charged 15,577,493 bytes
instead of 74,297,749 for the full encoded archive (79% less). Its file and
projection identity matched both downloaded-backup and new Runtime reads;
one byte less than the observed transfer charge refused before publication.
This is a loopback byte-count comparison, not a production latency claim.
Reproduce under an isolated local provider with
`python3 scripts/runtime-pin-import-holdout.py RAVEL BUILT_RAVEL --project --rustfs`.

A [real Garage read-only mirror](../../research/exchange/S3_PIN_PROJECTION_GARAGE.json)
contained only the remote marker, backup descriptor, and the two checked
parts needed by its selected file. The sender and local archive were
offline. Ravel recovered the exact file, but whole-backup fetch refused
the missing parts and published nothing. This does not qualify Garage
for conditional publication. Reproduce with
`bash scripts/s3-pin-projection-mirror-holdout.sh RAVEL BUILT_RAVEL GARAGE GARAGE_FIXTURE_COMMAND`
inside a disposable loopback RustFS fixture.

#### Direct content-only import into an independent Runtime

`ravel remote s3 … pin-backup-import BACKUP --pin NAME
--expect-artifact ARTIFACT [--as LOCAL_NAME] [--project]` restores one
entire pinned artifact, not the other artifacts in the same backup.
It admits the selected logical bytes and reads only verified indexed
parts required for those bodies. It verifies each native Blob while
installing it, then publishes the manifest and pin together. Use
`pin-backup-project` for a plain directory containing only selected
files, without creating a Runtime.

Direct import neither stages a complete archive nor restores a CI Run,
action-cache claim, deployment generation, or approval. Existing local
pins are not replaced. A part required by the selected artifact cannot
be omitted even when an unrelated selected-file projection would work.

In the [actual Garage partial mirror](../../research/exchange/S3_PIN_RUNTIME_IMPORT_GARAGE.json),
a 12-byte artifact imported with the original backup and Runtime
offline. The larger sibling could not be imported because its required
parts were absent. The new Project stored only its new retention pin
and no Run. The native RustFS test separately restores a pinned 9 MiB
artifact into fresh Runtime metadata as well as qualifying the existing
whole-archive and read-only resume paths.

#### Stream a complete offsite pin set into a new Runtime

`ravel remote s3 … pin-backup-import-all BACKUP [--prefix NAMESPACE]
[--project]` verifies and atomically restores every captured pin. It
admits the distinct decoded bodies and complete encoded pack plus
manifest against the usual two budgets before fetching a part or
creating a Runtime. It verifies each part, each logical Blob, the
reconstructed index and footer, and the exact encoded pack in one
forward payload traversal. No temporary complete pack is needed.

Only after verification does the Runtime publish the entire pin set
and its artifact manifests together. Missing parts or a conflicting
pin refuse the batch. As with local pin import, an interruption can
leave verified immutable bodies without an artifact or pin. Repeating
an identical import creates no new pins. Nothing imports a Run, cache
claim, generation, or approval. For an incomplete mirror, use selected
projection or a single pin if only its parts are present.

The [real RustFS trial](../../research/exchange/S3_PIN_SET_DIRECT_RAVEL.json)
recovered three names, two artifacts, and an 88.72 MB set of distinct
payloads with the sender and its archive offline. It downloaded the 11
encoded parts once, needed no full encoded scratch archive, and restored
no Runs. Both the decoded and transfer budgets refused one byte short
before creating a Runtime.

Reproduce with
`python3 scripts/runtime-pin-batch-holdout.py RAVEL BUILT_RAVEL --rustfs`
inside an isolated RustFS fixture.

#### Prepare a portable read-only seed, including on Windows

`ravel remote s3 … pin-backup-seed BACKUP --into NEW_DIR
--resume-byte-budget BYTES` prepares a bounded cache in a new directory.
It plans distinct checked parts in archive order, retaining those that
fit, then publishes once. No archive, Runtime, mutable cache, or
lease is created. The seed can be copied to another supported
machine for a restore bound to the same remote and backup:

```sh
ravel remote s3 … pin-backup-fetch BACKUP --into RESTORED \
  --resume-dir SEED --resume-read-only
```

The receiver verifies each cached part again. Missing parts are fetched
without mutating the staged seed. A complete seed can supply every
part without provider payload reads; the receiver still reads the
checked descriptor. A fresh directory can be prepared on native NTFS
without enabling the separate writable resume journal on Windows.

For the [actual Ravel executable backup](../../research/exchange/S3_READ_ONLY_SEED_RAVEL.json),
an 8 MiB seed retained one of nine checked parts. Read-only restore
reused that part, fetched the eight missing ones, and preserved all
seed bytes. The RustFS regression also prepares complete seeds and
restores with zero additional payload part requests.
