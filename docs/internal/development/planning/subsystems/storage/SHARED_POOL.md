# Independent local object pools

```sh
ravel pool init /absolute/path/to/storage
ravel --at first-repo init --pool /absolute/path/to/storage
ravel --at second-repo init --pool /absolute/path/to/storage
ravel pool status /absolute/path/to/storage
```

Each repository still has independent metadata, branches, policy, and working bytes. Only verified immutable native objects share physical storage. Repository readiness follows durable enrollment. If initialization is interrupted after enrollment, repeating `init` at that repository recovers the same logical identity and binding.

Pool and repository roots must be independent directories. Both existing ordinary repositories and fresh paths without `--pool` retain their original private object stores. Ravel refuses a missing or differently identified pool rather than silently opening an empty private store. The compact enrollment registry is machine-local and binds repository identities to exact paths. Existing repositories can rebind after a verified offline move of the same pool. Online migration, detach, and destructive reclamation are not implemented in this profile. Treat enrolled objects as local shared data, not as cross-user isolation.

`ravel pool audit PATH [--deep]` reports physical object files and bytes, optional Unix allocated bytes, and a union of roots observed from repository metadata (including staged entries, pending operations and retained Project pins). Each repository is read in its own transaction; the pool is not globally frozen. Missing members or unexpected objects suppress the unseen-object count. The report is advisory and never reclaims data.

The same scan attributes loose-file lengths and available allocated blocks
to retained observed IDs. Unseen byte totals follow the same conservative
conditions as the unseen object count: complete observed enrollment,
no unexpected entries, every observed root present loose, and no pack
layout. They are differences within the captured observation, not proven
reclaimable space. The allocated figures are filesystem block totals
and need not equal bytes freed by removing a file.

### Inventory parsing evidence

The advisory inventory decodes the two-digit shard once and the 62-digit leaf directly into one Object ID. It no longer allocates a concatenated filename for each physical object. Lowercase and exact-length validation, physical/allocated byte counts, retained-object checks, and the rule that unexpected entries suppress unseen-object estimates are unchanged.

`python3 tests/bench/pool_audit.py --baseline OLD_RAVEL --candidate NEW_RAVEL [--tmpdir PATH]` compares full report equality on every timed pass. In eight alternating pairs over 65,539 physical entries (three real retained objects and 65,536 synthetic unretained inventory names), Linux median was 110.0 → 99.6 ms on tmpfs and 168.9 → 137.7 ms on the local ext4 workspace. This is inventory-only evidence, not a format change, general storage speedup, or reclamation permission.

The inventory now opens and checks the expected pool ID before scanning, then holds no-follow directory handles for the objects directory and each shard. An old pool handle rejects a replacement pool at the same path. The root-union budget also refuses before growing beyond its distinct-object limit. This is still advisory, not an atomic snapshot of active writers. On an additional same-report ext4 comparison against the allocation-free decoder alone, the anchored path's median was 131.9 ms versus 123.4 ms (about 7% more); the added checks are kept for directory and identity safety, not advertised as another speedup.

An explicitly attached native Blob pack is shared by enrolled repositories. `pool audit` reports committed pack files, physical packed record copies, distinct packed Blob IDs, retained IDs present only in packs, and unregistered directory entries separately. It checks each captured locator against the first registered pack containing that exact ID. Deep mode also verifies every committed packed payload, even duplicate representations, and binds the physical pack bytes to the exact name in the catalog. The physical and logical checks share one payload scan; shallow mode remains a locator and footer census. Loose and packed counters are not added as if they counted disjoint logical IDs.

The SQLite snapshot is closed before scanning physical packs. A cooperating pack writer can commit a newer generation while the scan reports its earlier generation; root observations are still per repository, not globally frozen. A missing member remains explicitly unverified, and a missing/misdirected committed locator fails instead of describing unregistered data as available. Packed mode still withholds unseen-object estimates. No deletion or retirement command is added.

A six-pair optimized ext4 CLI survey of two enrolled Ravel histories counted 183 packed records, 167 distinct packed Blobs, 16 retained only in packs, and one intentionally unregistered entry. Both modes agreed on every inventory field except the depth flag. Timings separate index census from physical verification; see [raw survey](../../research/storage/PACKED_INVENTORY_RESULTS.csv). Reproduce with `scripts/packed-inventory-holdout.py RAVEL GIT_ROOT EXT4_SCRATCH`.

### Rebind the same pool after an offline move

Quiesce clients before moving a shared pool. After moving it, use
`ravel --at REPOSITORY pool rebind NEW_POOL_PATH --expect EXACT_POOL_UUID` separately for each enrolled repository. The old configured path must be absent. The destination must be a physically stable, independent pool with the same identity and the exact repository's existing enrollment. The command will not join a different pool, copy data, move repository refs, or strip old registration. It verifies the exact retained closure (including staged data and Project roots) against the destination while holding the worktree lock and refuses a pending worktree operation. Only then does it atomically replace that repository's binding pointer. A verified repeat is harmless.

A different pool identity, an old location that still exists, or missing/damaged retained bytes refuses without changing the pointer. For an ordinary v1 pool, retained loose files must still be present even if a matching pack is attached. An explicitly recovered compact v2 pool has a distinct reader floor and can retain exact objects only in its packs. A failure between member rebindings is safe: each peer retains its own pointer until it is individually rebound. The focused process-cut tests cover both sides of pointer publication; the offline move itself is an operator action, not an online migration protocol or permission to retire storage. Unix syncs the new binding's parent directory before returning success; process-cut evidence is not a Windows power-loss proof.

At `04cfcf5`, the hosted native Windows job 155702122674 passed both relocation pointer process cuts, the two-member CLI/API test with exact Project pins, and the packed census concurrent writer test. The other three portability jobs also passed.

Deep survey now reads a shared exact Blob only once when multiple verified members refer to it in the same physical pool. Typed edges and repository metadata are still verified separately. A duplicate physical directory with the same pool UUID is not counted as the original, and the bounded positive Blob proof cache never crosses audit calls. Fresh audits still reject damaged payloads. This remains advisory, not a globally frozen root or reclamation proof.

Eight interleaved warm ext4 CLI pairs over three independent repositories (real Ravel source files and distinct 8 MiB control files) reduced overlapping-history audit median from 76.9 to 40.0 ms, with matching receipts and eight wall wins. The disjoint control was 77.7 versus 80.0 ms with mixed pair timings. [Raw rows](../../research/storage/SHARED_BLOB_AUDIT_RESULTS.csv). Reproduce using like-for-like debug builds and `python3 tests/bench/shared_blob_audit.py BASE CANDIDATE EXT4_SCRATCH --revision 58268b6e3c0a5be4b41448fcf0605ce46c1241b03fbe68df8c2e6b0832188d9c`.

### Record bytes before any retirement decision

If committed packs overlap or routes have been replaced, the packed census reports the count and framed bytes for records that serve both locator views, the active route only, the legacy locator only, or neither view in the captured catalog. It computes exact spans from the verified index boundaries, including each record header and its encoded body, without an extra payload pass. Pack headers, footer/index bytes, and SQLite bytes remain outside those role counters. The existing allocated filesystem totals are separate.

The new totals distinguish bytes still required by older readers from copies selected by the current fallback route. “Neither” does not mean safe to remove: a reader can still hold an older captured route and the root census is not a global retention lock. No files or locators are removed. A four-pack fixture reconciled every byte against complete file sizes, counted all four roles before and after relayout, and matched shallow and deep output. The existing concurrent catalog-snapshot and process-cut tests remain unchanged.

### Capture coherent registered repository roots

`ravel pool audit PATH --freeze-roots [--deep]` is an explicit advisory
mode. It opens and validates enrolled physical peers, reserves the shared
enrollment writer and each registered repository's SQLite writer, then
captures the exact typed root union while those reservations overlap.
This uses SQLite's single-writer [transaction semantics](https://www.sqlite.org/lang_transaction.html)
and independent-connection [isolation](https://www.sqlite.org/isolation.html).
A changed enrollment, missing member, busy writer or pending worktree/merge
journal refuses the capture rather than returning an incomplete "frozen"
claim. Reservations are attempted without busy waits. The mode admits up to
16 members; checkpoints reject a capture that exceeds the 250 ms observation
window. This is not a hard real-time promise.

The locked phase reads recorded roots, including stage, Project pins and
retained history. It releases the reservations before the typed graph walk,
the deep Blob checks and the physical scan. The receipt reports captured
root count and measured reservation time. Packed routes, unregistered files,
other Project/runtime databases, and holders of older reader handles are not
fenced. The snapshot does not authorize reclamation; default audit is
unchanged. No files or refs are removed or moved.

Eight rotated pairs per depth on ext4 used actual source files, exact
Project Snapshot pin generations and staged entries across four overlapping
or eight spread member repositories. Every audit report matched the ordinary
advisory mode after removing the extra receipt. Writer reservation medians
were 1.03–1.12 ms (four members) and 2.21–4.27 ms (eight); the longest
observation was 13.33 ms. Independent busy writers caused refusal in 6.57 ms
and 13.30 ms, with ordinary audits still usable. These are measured hold
times, not a storage-reclamation or general timing guarantee.

[Raw cases](../../research/storage/FROZEN_ROOT_CAPTURE.csv); candidate
optimized binary SHA-256
`9a53838fe300bf67bb17e4abda21729e47d23598194a1d4b3f9404432343b55d`.
Run `python3 scripts/frozen-root-holdout.py RAVEL GIT_ROOT b2e5797 EXT4_SCRATCH`.

### Inspect the largest loose files outside captured roots

`ravel pool audit PATH --deep --freeze-roots --top-unseen N` optionally
reports up to 64 exact loose-object IDs not found in that recorded root
set. Ranking uses allocated bytes when available, otherwise file bytes,
with deterministic ID tie-breaking. The inventory uses a capped ranking
heap and no extra payload reads for the ranked files. Missing retained
objects, unexpected entries, packed layouts or an incomplete observation
refuse the detail request; the ordinary audit retains its prior behavior.

The reservations are released before the walk and physical scan, so
an object published immediately afterward can appear in this list. It
is unsuitable as an eviction, garbage-collection or removal authority.
The command neither changes references nor removes any object.

### Named files outside the observed pack catalog

`pool audit` reports apparent file bytes, Unix allocated bytes, and the
largest ordinary canonically named pack observed outside the captured
catalog. Symlinks, nonregular entries or failed stats are unavailable;
noncanonical names still count as ordinary unregistered directory entries
but not as named pack bytes. This is a stat-only observation, not proof
that a file is a valid pack. It is never opened, registered, or removed.

A writer can publish a new pack after the catalog is captured; such a
pack can legitimately appear in the observation until the next audit.
No reclaimable estimate or retirement authority follows from these fields.

An ext4 CLI fixture copied real raw/compact packs from an independent
disposable pool. Across six interleaved pairs per shallow/deep mode the
new fields matched both files exactly (20,055,341 apparent and 20,062,208
allocated bytes); prior fields and file hashes were unchanged. The real
pack was never made available through the recipient catalog. This is
diagnostic coverage, not a latency claim. See the
[raw rows](../../research/storage/PACKED_UNLISTED_OBSERVATION_EXT4.csv)
and `python3 scripts/packed-unlisted-observation-holdout.py BASE TRIAL ASSET SCRATCH`.

### Confirm the same captured registered root set

Frozen audits report `frozen_root_capture.root_set`: a deterministic
identity of the pool UUID, registered repository IDs, and sorted typed
root union. It omits paths, writer timings, per-member root attribution
and physical files. The digest is computed after writer reservations
are released. `--freeze-roots --expect-root-set ID` refuses a different
new capture before the retained payload walk, including when the two
root sets have the same count. It also works with `--deep --top-unseen`.

A matching report is not a lease: a writer can publish after capture,
and a different physical representation or an unreferenced loose
object can hold the same root set. The option cannot authorize removal
or infer unchanged physical inventory. Two real Ravel source fixtures
showed staged roots changing the identity, then restoring it on
unstage while the extra physical files remained. Both the four-member
overlap and eight-member spread controls matched ordinary audit
observations and refused a live SQLite writer without a busy wait.
[Exact source fixtures](../../research/storage/FROZEN_ROOT_SET_PROOF.json)
and [four interleaved rounds](../../research/storage/FROZEN_ROOT_SET_4WAY.csv).
Reproduce with `scripts/published-archive-retention-scope.py` and
`--check-root-receipt`.

A separate two-member offline-move rehearsal preserved one exact Project
Snapshot and a staged file, including its index entry. The frozen audit
refused while zero or one member was rebound; after both native rebinds,
the exact captured root-set identity and all 39 retained objects matched
the original observation. This is the same pool moved offline, not proof
that a replacement physical pool is complete.
[Rehearsal receipt](../../research/storage/FROZEN_ROOT_SET_REBIND.json).
Run `python3 scripts/frozen-root-receipt-rebind.py RAVEL RAVEL_GIT EXT4_SCRATCH`.

## Retained pool checkpoint and offline recovery

```sh
ravel --json pool audit OLD_POOL --deep --freeze-roots
ravel pool checkpoint OLD_POOL --expect-root-set ROOT_SET --into IMAGE
ravel pool verify-checkpoint IMAGE
ravel pool check-recovery OLD_POOL IMAGE --expect-checkpoint CHECKPOINT
# Stop every user of OLD_POOL and move it to a separately retained location.
ravel pool recover-checkpoint IMAGE --expect-checkpoint CHECKPOINT --into NEW_POOL
ravel --at MEMBER pool rebind NEW_POOL --expect POOL_UUID
```

The checkpoint copies one exact captured retained closure for at most 16
enrolled repositories. It checks the root set again before publication.
The image is not a live pool and cannot be bound to a repository. Use
`--packed` for compact immutable checkpoint data; ordinary recovery creates
an ordinary loose pool for independently checked member rebinding.

Recovery requires the old bound path to be absent and refuses to recreate
it. This makes each repository's exact rebind check mandatory. In particular
a post-checkpoint staged object or ref may make rebinding fail. Keep the old
generation and repository metadata, and do not switch an active pool. The
checkpoint does not archive working files or repository databases and does
not claim those later changes can be reconstructed. No command here deletes
an original object or changes a binding implicitly.

While the original pool is still available, run the pinned recovery check.
It deeply verifies the image and checks that every currently enrolled
repository's typed roots are covered by the recoverable closure. A removed
root does not require another checkpoint if all remaining roots are covered;
the JSON result distinguishes coverage from an identical root set. A newly
staged object absent from the image, or changed enrollment, refuses the
check before any downtime. The observation is not a lease: stop writers
before the move and still verify each repository's rebind.

The [Ravel and QOI rehearsal](../../research/storage/POOL_RECOVERY_PREFLIGHT.json)
checked 8,956 retained objects. Replacing a staged Blob was refused at the
same root count, while removing that staged root was covered. After
restoring the original stage, both members rebound offline and verified new
commits; the original generation was kept. The existing
retained-pool checkpoint reproducer accepts --check-recovery for this case.

Git likewise distinguishes reachability from safe concurrent reclamation.
Ravel uses a fresh offline generation here, not an in-place age-based prune.
[Git maintenance boundaries](https://git-scm.com/docs/git-gc).

On the matched Ravel (355 commits) and ripgrep (290 commits) fixture, both
layouts preserved 6,236 exact objects (53,384,858 logical bytes), including
the staged file and excluding one intentionally unretained 8 MiB body.
The separate image occupied 70,205,440 bytes loose or 18,747,392 bytes packed
on tmpfs. Packed build and recovery took longer in this observation, so it
is opt-in. The recovered live pool stayed loose, a newer local root blocked
rebind, and the original generation remained intact.
[Exact records](../../research/storage/RETAINED_POOL_CHECKPOINT_HOLDOUT.json)
and [reproducer](../../../../../../scripts/retained-pool-checkpoint-holdout.py).

### Writable compact recovery

Add `--packed-live` to `pool recover-checkpoint` to keep the recovered
retained base grouped/packed rather than expanding it all into loose
records. This creates a separate pool with its own explicit v2 READY
and registry floor. Older Ravel readers reject the pool; ordinary v1
recovery remains available. Enrolled repositories still rebind one at
a time, after the original location is unavailable and every current
retained Blob and metadata record has passed deep verification.

The existing pools and checkpoint images are not changed. Once rebound,
ordinary new writes remain loose beside the immutable base and retain
the same native IDs. A deep audit distinguishes retained grouped
metadata, packed-only Blobs and loose records. An older displaced
generation is not reclaimed or automatically deleted. New writes made
after checkpointing can block rebinding if they are absent from the image.

On the same two real histories on ext4, both installed layouts preserved
6,236 objects and could accept fresh native commits. Ordinary recovery
allocated **70,225,920 bytes** versus **18,776,064 bytes** compact.
The one-pair recovery took 5.08 s loose versus 3.19 s compact, while
combined member rebind and verification was slower (0.46 vs 1.08 s).
These timings are observations, not universal throughput claims. An
independent older reader opened the ordinary recovery and refused the
compact one at the pool marker. The user-visible scope does not include
retirement, live replacement, or changing the default layout.
[Paired receipts](../../research/storage/COMPACT_LIVE_POOL_HOLDOUT.json).

### Checkpoint inventory readback

Checkpoint verification accounts from the typed decoder's own validated
length and streams each retained Blob once. It still verifies metadata,
every payload identity, and external Gitlink shape; logical budget and on
disk formats are unchanged. On Ravel and QOI histories (8,263 objects,
72,650,681 decoded bytes), eight paired release runs gave median full
verify times of **215.7→127.3 ms** loose and **250.4→166.0 ms** packed.
Seven pairs improved in each layout, with exactly equal receipts and one
slow candidate observation in each. Small-control runs remain dominated
by startup. [Raw paired data](../../research/storage/RETAINED_INVENTORY_PAIRED.jsonl);
[fixture builder](../../../../../../scripts/build-retained-inventory-fixtures.py) and
[paired verifier](../../../../../../scripts/benchmark-retained-inventory.py).

### Larger retained shared pools

`pool checkpoint`, `pool verify-checkpoint`, `pool check-recovery`, and
`pool recover-checkpoint` each accept `--byte-budget BYTES`. The default
remains 2 GiB. Each receiving command applies its own budget before
opening archived object storage and checks actual decoded content against
the declaration. A budget supplied during creation does not authorize
later verification or recovery. The v1 checkpoint representation, root
receipt, member identities, and offline rebind requirements are unchanged.

In the [two-history holdout](../../research/storage/SHARED_POOL_WIDE_CHECKPOINT_REAL.json),
a 2,240,388,748-byte retained closure was checkpointed, independently
verified, and recovered with the original shared pool offline. Both
members explicitly rebound and passed deep verification. A selected
2 GiB-plus file matched byte-for-byte. Under-budget controls did not
publish either a checkpoint or a replacement. Reproduce with
`scripts/wide-shared-pool-checkpoint-holdout.sh`.

### Retained histories larger than a single metadata group

`pool checkpoint --packed --group-metadata` writes disjoint immutable
metadata groups when more than one is needed. The single-group and
ordinary layouts keep their existing checkpoint bytes and reader format.
A split image has a separate format marker. Its file catalog is checked
against the exact retained typed metadata, not merely its own declaration.

With the original pool path offline, `pool recover-checkpoint --packed-live
--group-metadata` can install those records as a new live pool in an
independent path. Each enrolled repository still explicitly rebinds.
Older readers refuse the newer format before reading its refs. This is not
an in-place migration and never retires the original pool or its records.

The [QEMU v2.10 holdout](../../research/storage/GROUPED_POOL_QEMU_RECOVERY.json)
verified the image and restored 327,462 native objects, including 195,823
grouped metadata records. The verified enrolled root and exact Git VERSION
bytes survived the offline move. The loose source occupied 7.39 GB, and
the recovered compact pool 2.14 GB on the measured filesystem. Together
with the independently retained image, all three occupied 11.67 GB
during recovery. This measures combined packed Blobs and grouped metadata,
not the isolated savings of grouping or a general timing claim.

The [65,537-Commit control](../../research/storage/GROUPED_POOL_IMAGE_BOUNDARY.json)
also installed a new live group layout, then made a normal successor
Commit and verified that the previous retained tip stayed exact.

An optional `--reuse-image-blob-pack` on packed live recovery copies one
exact compact image Blob pack into the new independent pool. It never
hard-links the old file or skips physical and logical verification.
If the image does not have an exact reusable pack, ordinary encoding
still runs. The receipt records actual reuse, not just the requested mode.

On two real Ravel/QOI histories with a 2.16 GB repetitive holdout file,
four balanced ordinary/reuse invocations preserved identical pack IDs.
Median recovery was 16.69→11.28 seconds wall and 16.33→10.96 seconds CPU.
A separate 72 MiB deterministic random control also benefited, with
6.53→3.00 seconds median wall. Both recovered the named roots and exact
payload. These are [measured fixture outcomes](../../research/storage/SHARED_IMAGE_BLOB_PACK_REUSE.json),
not universal timings; ordinary recovery remains the default.

### Unpublished large Blob stages

From an enrolled or private repository, run `ravel pool loose-staging`
for the managed staging census. `--cleanup` removes only unpublished
managed files while excluding cooperating writers; it refuses foreign
entries, never scans published shards and leaves legacy temporary files
alone. Large streaming writes use this separate shelf when it shares
the object filesystem. Small writes stay on their existing path.

A disposable process cut left one 4,194,328-byte stage. Cleanup refused
while the writer held its lease, then recovered the space after the
process exited without changing existing Blobs. An older executable
deep-verified and restored a new exact 32 MiB committed Blob
([receipt](../../qualification/LOOSE_STAGING_OLDER_READER.json)).
In six alternating fresh-repo Linux debug pairs, 64 MiB add median was
121.2 ms before and 126.1 ms with staging; medium controls were flat.
[Raw pairs](../../research/storage/LOOSE_STAGING_PAIRS.jsonl).
This is not a collector for unreferenced published objects.

### Opt-in guarded shared pool

`ravel pool init PATH --guarded` creates a loose shared pool with a format-4
reader fence. A compatible repository holds a shared maintenance lease
until its pool handle closes. `ravel pool maintenance-check PATH --expect UUID`
tries the opposite lease without waiting, checks the exact registry, then
releases it. Success reports only the instant observed. It does not grant
permission to retire live objects.

`pool recover-checkpoint --guarded-live` restores a separate loose pool
with the same verified identity, enrollment and retained closure.
It does not convert an existing pool in place. In the disposable proof,
a native repository blocked the check across processes, hard exit released
it, and an offline guarded replacement preserved the exact tip after rebind.
An older executable [refused to open or enroll](../../qualification/GUARDED_POOL_OLDER_READER.json)
without changing the pool or member. The ordinary format remains the default.

With the recorded identity and frozen root receipt, use
`ravel pool maintenance-plan PATH --expect-pool UUID --expect-root-set ID`
for deep inventory under the exclusive format-4 lease. It refuses active
compatible handles and stale roots. Omit `--expect-root-set` to capture
a new read-only receipt; changing storage still requires an exact root
receipt. The internal member reader borrows only the physical pool's
existing exclusive lease. Guarded capture scans one read-only member
snapshot at a time, with the existing registry budget, rather than
reserving every metadata writer at once. The ordinary advisory freeze
retains its narrower simultaneous-reservation bound. `--top-unseen` remains
limited to completely observed loose-only storage. The lease is released
before the response returns, and the report is not an apply token.
In the three-owner test, a staged Blob and published Project Snapshot
remained retained, the one unrelated Blob was reported, and its bytes
were left intact. A 128-member Linux fixture verified 385 retained
objects with a 48-descriptor process limit and no SQL writer reservation.
The old release refused the wide case; both returned the same exact
eight-member control receipt.
[Wide-root receipt](../../research/storage/GUARDED_WIDE_ROOT_CAPTURE.json).

### Compact exact duplicate loose Blobs

On Unix, `ravel pool compact-loose PATH --expect-pool UUID
--expect-root-set ROOT --expect-pack PACK --blob ID` previews an explicit
set of redundant loose files; repeat `--blob` to select more. Obtain
`ROOT` from a deep frozen audit and `PACK` from a verified pack attachment.
By default nothing is removed. With `--apply`, the exclusive format-4
lease covers a new deep audit and removal. The named pack must serve
every selected Blob through both the original and active locators, and
every remaining loose copy is verified before the first removal.

Only duplicate loose names are removed. The pack, logical Blobs, refs,
and pinned roots remain. An interrupted command may remove a subset:
rerun with the same expected pins to check the rest. The command refuses
loose-only Blobs, conflicting handles, stale roots and ordinary pools.
It is not reachability GC or authority to retire a pack. A route census
with zero active uses does not prove a pack is unneeded by older locators.

A disposable Ravel + QOI Project retired 226 duplicate loose files,
reducing its loose namespace from 6,811,648 to 884,736 allocated bytes.
Two unchanged readers verified the existing source history, both Ravel
trees and QOI materialized exactly, and the portable Project Snapshot
verified after both owners and their shared pool were moved offline.
The process-cut fixture also verified continuation between two removals.
[Real receipt](../../research/storage/GUARDED_LOOSE_COMPACTION_REAL.json).

### Quarantine a completely superseded pack

On Unix, preview `ravel pool quarantine-pack PATH --expect-pool UUID
--expect-root-set ROOT --pack PACK` in a guarded pool. Apply only the
returned plan with `--expect-plan PLAN`. A pack with any current route
is refused. For remaining legacy locators, the replacement is the
earliest surviving pack containing each Blob, which need not be the
active route. The command rechecks exact roots and pack contents under
the exclusive lease. Published object IDs and active routes stay intact.

The checked pack is linked into `pack-quarantine/` before a single
catalog transaction changes legacy locators and records the quarantine.
Only after that transaction and a second deep proof does Ravel remove
the old live name. Retrying with the exact plan completes an interrupted
move. The archived name is never deleted here, including on retries.
It stays on the same filesystem and does **not** free the archived
pack's blocks. This is a recoverable quarantine, not unreachable-object
garbage collection or a backup on another device.
An operator who wants the exact physical pack back in the live catalog
may explicitly attach the archived file with normal `ravel pack attach`.

The same Ravel + QOI Project trial quarantined an 836,745-byte pack and
reassigned 113 legacy locators without rerouting current readers. Both
versions verified packed-only histories and the portable offline
Snapshot; the older compatible reader could reattach the exact archive.
The native fixture covered five process exits, including before and
after the catalog commit, with an earlier surviving legacy owner
distinct from the current route.
[Real receipt](../../research/storage/GUARDED_PACK_QUARANTINE_REAL.json).

### Checkpoint wide guarded pools

Use `ravel pool checkpoint PATH --expect-pool UUID --expect-root-set ROOT
--into NEW_IMAGE [--packed]` to hold the source pool's exclusive lease
through checkpointing. An ordinary advisory checkpoint retains its
previous reservation bounds. Use `pool check-recovery SOURCE IMAGE
--expect-pool UUID --expect-checkpoint CHECKPOINT` to verify the wide
image against the current guarded source. The stored manifest encoding,
root identities and decoded-byte budget do not change. Older readers
refuse images outside their previous enrollment limit.

The 128-owner trial built and verified a packed checkpoint with 385 typed
objects and a 48-descriptor limit. Recovery refused while the original
pool was online. After it was moved aside, a new guarded pool recovered
all objects, all 128 rebindings and the final owner's staged Blob. The
previous executable opened the rebound owners but refused the wider
checkpoint rather than reading a partial closure.
[Exact receipt](../../research/storage/GUARDED_WIDE_CHECKPOINT_RECOVERY.json).

Add `--guarded-live --pack-blobs` to `pool recover-checkpoint` to keep
verified Blob bodies in a format-4 pool. When the image contains exactly
the same complete Blob pack, Ravel verifies and copies that pack
instead of decoding its bodies into separate files. Otherwise it
builds a checked pack; metadata remains loose. Rebinding a guarded or
compact pool always deep-verifies the retained closure before updating
a member. The historical loose-only requirement for format-1 pools is
unchanged, and the original source path must still be offline.

On the same 128-owner fixture, the recovered guarded pool occupied
1,871,872 allocated bytes instead of 2,510,848 with loose recovery
(25% less). Both paths used the same checkpoint. All 128 rebindings
kept exact tips and the staged Blob, including reads by the older
compatible executable. A second move of the packed pool also kept the
selected owner's exact root and staged bytes.
[Paired recovery receipt](../../research/storage/GUARDED_PACKED_RECOVERY_REAL.json).

Forcing the guarded Blob-pack profile also works above the automatic
metadata-grouping threshold. A Ripgrep + QOI checkpoint preserved
15,199 objects (233,609,864 decoded bytes), including a 96 MiB Blob.
The archive used grouped metadata; the guarded recovery retained the
exact Blob pack but installed loose metadata and a valid format-4
maintenance lease. An earlier large test detected that automatically
grouping the restored metadata could select the unguarded compact
format. A dedicated threshold regression now checks the requested
reader fence as well as exact content.
[Real-histories receipt](../../research/storage/GUARDED_PACKED_RIPGREP_QOI.json).

### Opt-in guarded grouped metadata

Add `--group-metadata` to `pool recover-checkpoint --guarded-live
--pack-blobs` when you also want grouped metadata. A populated metadata
group uses the distinct format-5 reader fence, with the same shared and
exclusive leases. An image below the grouping threshold still installs
format 4. Requesting only `--guarded-live --pack-blobs` still uses loose
metadata. Neither option converts an existing pool in place.

Replaying the same real Ripgrep + QOI checkpoint into these two guarded
layouts allocated 176,304,128 bytes with loose metadata versus
141,733,888 bytes with grouped metadata. Both preserve the exact Blob
pack; the grouped target deep-verified 15,199 objects and the exact
96 MiB file after both rebindings. The earlier format-4-capable reader
refused the new marker. This compares two installed pools, not backup
size or a general performance claim.
[Exact paired receipt](../../research/storage/GUARDED_GROUPED_RIPGREP_QOI.json).

### Release the archived copy of a completed quarantine

`pool release-quarantine BANK --expect-pool ID --expect-root-set ROOTS
--pack PACK` previews one archive outside the live pack namespace. Repeat
with the returned `--expect-plan` to release that exact archive. The same
exclusive guarded lease is required. Ravel deeply verifies the enrolled
roots and both live catalog routes for each archived Blob, including
Blobs no enrolled root references. It refuses if any alternative is
missing or if the old live name still exists.

A durable intent precedes the archive unlink. A retry finishes an
interrupted unlink or directory barrier without dropping any additional
file. An archive restored later under the same name is not authorized
by an already completed release. This retires a redundant physical
copy, not a logical Blob, live route, or arbitrary file. Tests exercise
process interruption, not lost power or concurrent raw filesystem edits.

On a paired Ravel/QOI Project, the last archive name used 839,680
allocated bytes and contained 113 Blobs. Both the current and prior
readers still verified both members and exact source trees, and the
Project Snapshot recovered with its original members and pool offline.
[Exact holdout](../../research/storage/GUARDED_QUARANTINE_RELEASE_RAVEL_QOI.json).
Reproduce with `RAVEL_TEST_QUARANTINE=1 RAVEL_TEST_RELEASE_QUARANTINE=1`
and `scripts/guarded-loose-compaction-holdout.sh`.

### Reversible quarantine of explicitly selected, unreachable loose Blobs

Preview with `pool quarantine-loose BANK --expect-pool ID --expect-root-set ROOTS
--blob BLOB`. Repeat `--blob` to select multiple exact IDs. Apply only
with the returned `--expect-plan`. The guarded lease excludes every
compatible member handle. A deep walk of all enrolled roots must
finish before copying a name, and any selected retained Blob causes a
whole-request refusal. The operation never scans for or chooses
unrequested garbage.

An intent and all archive links are durable before any live name is
unlinked. `pool restore-loose-quarantine BANK --expect-pool ID --plan PLAN`
restores verified loose names without replacing another file. It can
restore an interrupted operation without requiring the current roots to
match the old preview. A restore intent prevents an old quarantine plan
from removing a restored name again. The archive remains on disk; this
does not automatically recover physical space or purge a logical Blob.
Runtime, Project object banks, unguarded pools, and uncooperative raw
filesystem changes are outside this scope.

The Ravel + QOI holdout staged and unstaged an actual 32 MiB file. An
independent member's staged Blob was rejected, the eligible native
record was restored byte-for-byte. The prior reader still verified
the live members, and the Project archive verified independently with
the original pool offline.
[Exact evidence](../../research/storage/GUARDED_UNSEEN_LOOSE_RAVEL_QOI.json).
Reproduce with `RAVEL_TEST_QUARANTINE_UNSEEN=1` and
`scripts/guarded-loose-compaction-holdout.sh`.

Export a completed plan with `pool export-loose-quarantine BANK
--expect-pool ID --plan PLAN --output BACKUP`. The resulting standard
BlobPack is independently readable. Then preview
`pool release-loose-quarantine BANK --expect-pool ID
--expect-root-set ROOTS --plan PLAN --backup BACKUP`. Apply only with
the returned `--expect-backup`. The pack must live outside the pool
and all enrolled worktrees. Release rechecks the complete current
root set and exact backup contents, records durable intent, and
removes only the archived local names. It never deletes the backup.
After release, reattach the backup pack to recover those objects.

The Ravel + QOI holdout retired 201 archived names (5,046,272 allocated
bytes), retaining an independent 1,273,856-byte pack. Both owners and
the offline Snapshot verified; three process cuts covered durable release.
[Receipt](../../research/storage/GUARDED_UNSEEN_LOOSE_BACKUP_RAVEL_QOI.json).
Reproduce with `RAVEL_TEST_RELEASE_UNSEEN=1`.

### Release a wholly unretained packed cohort

On Unix, copy the exact named `BANK/packs/PACK.pack` to an independent
backup outside the bank and every enrolled worktree. A hard link to the
live pack isn't sufficient. Then preview `ravel pool release-unseen-pack
BANK --expect-pool UUID --expect-root-set ROOTS --pack PACK
--backup BACKUP`. Apply only with the exact returned `--expect-plan`.

The lease fences compatible owners. Both the active and old-reader routes
must resolve to the selected pack, no other registered pack may contain
its records, and neither the before nor the after deep root proof may
find any selected Blob. The complete external pack is verified before
catalog publication and must retain the same file identity and version
through local unlink. SQLite commits the route retirement and recovery
intent together, before unlinking the exact old packed name. A
reappearing pack is not removed by its previous release plan. Reattach
the external pack to recover its contents; the operation never deletes
that backup. Neither this operation nor its survivor mode authorizes Runtime GC.

The [Ravel + QOI holdout](../../research/storage/GUARDED_UNSEEN_PACK_RAVEL_QOI.json)
retired a 201-record pack (1,273,856 allocated bytes in the pool) after
refusing the same pack while an owner still had those records staged.
The independent backup retained its own copy; a second receiver verified
all 201 records, the previous reader still verified retained roots, and
the Project restored offline. Four process interruption sites, a
duplicate pack, and an unrelated catalog route are covered by native tests. Reproduce with
`RAVEL_TEST_RELEASE_UNSEEN_PACK=1`.

### Rewrite a mixed pack with an explicit survivor subset

Supply `--survivor-pack PATH` to the same release operation to keep a
nonempty proper subset of the old pack's verified Blobs. Build the subset
with `pack create --compact` and explicitly selected content IDs. The
full external backup remains mandatory. The plan pins both physical
identities. Nothing selects unrooted objects automatically: an omitted
Blob that belongs to any enrolled root causes refusal. Overlap with a
third registered pack still refuses this narrowly scoped operation.

The replacement is installed from the verified file handle before its
routes change. One catalog transaction moves every surviving legacy and
active route, removes only the omitted routes, and records the release.
A crash after replacement attachment can resume without removing the
old route or reinstalling the survivor. Later cuts preserve exact roots
and the independent full backup. Ordinary packs are not rewritten
implicitly.

On the [real Ravel + QOI holdout](../../research/storage/GUARDED_MIXED_PACK_RAVEL_QOI.json),
the live pack fell from 1,286,144 to 16,384 allocated bytes, preserving
four retained records and retaining the 205-record independent backup.
The staged-data control refused removal; the old reader and an offline
Project Snapshot verified. This compares live pool footprint, not total
capacity including the separate backup. Native tests cover five cuts.
