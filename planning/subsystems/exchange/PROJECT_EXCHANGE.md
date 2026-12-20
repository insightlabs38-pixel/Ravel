# Portable Project Snapshot exchange

`ravel project bundle main --into release.ravel` exports the exact published Snapshot selected by `main`, its complete ancestor spine, and every referenced canonical manifest and native commit closure. The archive uses a single sorted object set per logical repository, so sharing across ancestor revisions is retained. It also carries historical components that are no longer in the current manifest.

`ravel project restore release.ravel --into recovered` verifies the whole bundle and publishes the selected Snapshot on `main` in a new directory. Pass `--reference NAME` to use a different destination reference. The restored Project and logical repository IDs are unchanged; object pools are independent, with new local bindings. To inspect files, create a view with `ravel --at recovered project workspace create restored --from main`, then run `ravel --at recovered project workspace materialize restored --into source`. Native repository branches, active worktrees, local execution receipts, attestations, Change Sets and deployment state are not copied by this command.

The destination must not exist. Interrupted or rejected transfers leave either no destination or one without a ready marker. Ordinary `project init` refuses to promote an incomplete restore. Inspect or discard the incomplete destination and retry to a fresh path. Bundle integrity detects corruption; it is not proof of authorship.

## Fetch and reconcile an existing Project

Use the exact remote Snapshot ID from `remote project-describe`:

```sh
ravel --at receiving remote project-fetch /path/to/bank --branch main --expect-snapshot "$INCOMING" --into peer
ravel --at receiving project snapshot tracking
ravel --at receiving project snapshot show tracking:peer
ravel --at receiving project snapshot plan-tracking peer --ref main --expect "$LOCAL" --expect-incoming "$INCOMING"
ravel --at receiving project snapshot prepare-tracking peer --ref main --expect "$LOCAL" --expect-incoming "$INCOMING"
ravel --at receiving project snapshot resume "$OPERATION"
```

Fetch requires the same logical Project and all exact historical component
bindings. It verifies the typed closure and reuses already-present object
bodies without rewriting them. It does not move any published ref, trigger a
deployment, change the active manifest, or change staged/dirty files. Advance
a tracking name by adding `--expect-tracking OLD_ID`; the same upstream
remote and branch must extend that exact ID. A failed or interrupted fetch
does not expose partial tracking history. Unreferenced verified native objects
may remain, and the exact retry can reuse them.

The same workflow works against an S3 object bank: use
`remote s3 --endpoint URL --bucket BUCKET --prefix PREFIX project-fetch`
with the same pin and tracking options. Its receipt separates descriptor,
provider metadata, and provider Blob bytes; a verified unchanged local Blob
does not require a provider body read. The loopback ZeroS3 provider fixture
retained a 65 MiB file while fetching both repositories’ 24 newly needed Blob
bytes; an exact retry fetched no Blob bytes. Provider metadata validation and
all native deep checks still run.

For a bandwidth- or request-sensitive provider, add
`--reuse-local-metadata` to use exact verified Commit and Tree records
from up to four distinct bound pools. Reused records are read directly;
only missing provider metadata is written to a private staging pool.
The descriptor and full native verification remain mandatory. Wider
Projects use the ordinary provider path.

On a same-binary Ravel/ripgrep holdout, the opt-in needed 58 provider
metadata objects (70,708 bytes) instead of 3,258 (3,692,973 bytes). Blob
transfer and installed native bytes were identical. An exact retry
transferred no metadata or Blob bodies, but still read the descriptor.
These are transport counts, not a general timing claim.
[Exact evidence](../../research/exchange/PROJECT_METADATA_REUSE.json).

On Unix, add `--resume-dir /independent/private/path` to retain verified
segmented parts for the same remote, Project, Snapshot and descriptor.
An already checked part can serve a later tracked receive without a provider
body read. Use a new directory when those identities change. A resume
directory must not overlap the Project, any bound repository, or any bound
pool. The receipt reports network Blob bytes separately from reused part
bytes; whole native Blob and closure verification still gate tracking visibility.

Review and verification work offline. The read-only plan compares exact
component pins against a verified common Snapshot or a previously accepted
upstream baseline. It keeps independent local commits, takes non-conflicting
incoming pins, and reports the base, local, and incoming pin for conflicts.
A conflict creates no proposal. Reconcile does not merge component commits
or choose a new layout. Explicitly resolve overlapping repository changes
first, then prepare a normal proposal from the intended native pins.

Only a published local reconciliation advances the remembered baseline.
Preparing or aborting a proposal cannot advance it. The baseline is local
workflow state, not copied in Project archives. The ordinary local policy
still applies: the required pipeline must attest the exact proposal before
resume; no upstream CI results are imported.
After its first successful tracking fetch this Project database uses schema 5.
Older binaries refuse it rather than confuse tracked and published history.
Use an exact backup and a current compatible Ravel when moving the Project.

## One backup for diverged refs

Use `ravel project bundle-refs --primary main --into history.ravel` to capture all published Snapshot ref names and tips from one database read transaction. The archive deduplicates shared Snapshot ancestors and native objects within each logical repository. It skips unpublished intents and worktrees. The primary ref chooses the active manifest at restore; an unpublished manifest edit is not backed up. The writer refuses an absent primary, more than 256 refs, or a selection over the archive's existing Snapshot, pin, repository or object budgets rather than silently truncating it.

Run `ravel project verify-bundle-refs history.ravel` to check it in disposable scratch. `ravel project restore-refs history.ravel --into recovered` restores all original names and exact tips in one new Project. The new Project is not ready until object closure, the archive checksum and its complete ref table are verified and installed. The single-ref version remains unchanged and is still used by S3. This is a full offline backup, not incremental transfer or a backup of local runtime state.

In the three-ref validation fixture (two diverged heads plus an alias for their shared ancestor), the combined archive was 3,150,183 bytes versus 6,298,379 bytes for three independent single-ref files. It restored all three after the original repositories were moved away. This comparison measures archive size for that fixture, not a general compression or speed claim.

## Thin backup files

After taking two named-ref backups of the same logical Project, store a thin increment instead of a second full transfer:

```sh
ravel project bundle-delta base.ravel next.ravel --into next.rvdelta
ravel project expand-bundle base.ravel next.rvdelta --into expanded.ravel
ravel project verify-bundle-refs expanded.ravel
ravel project restore-refs expanded.ravel --into recovered
```

The increment borrows byte-identical native records from the exact base file and coalesces neighboring borrowed spans. Expansion verifies the base and increment, checks ranges and total size, and publishes only a byte-exact v2 archive after a structural check. It leaves every input untouched, refuses an occupied destination, and cannot install a ref. The independent deep dry-run or restore verifies object and retention semantics. These commands need the local base file; they are not incremental S3 push or an in-place restore. Staging still needs space for the full reconstructed backup.

In the two-repository recovery fixture, expansion reconstructed a 1,053,297-byte target from a 3,463-byte increment with both real source repositories and the original target moved away. The fixture retained its exact old and new refs, refused a different valid base, and rejected a corrupted increment or out-of-bounds copy without leaving a published output. Savings depend on how much history is shared.

Project archive and all-ref diagnostic selection reuse each verified immutable manifest within the same database read transaction. They still reassemble and verify every Snapshot and exact pin row. On 160 real SQLite Snapshot records over eight native repositories, six alternating optimized runs reduced selection median from 16.97 to 5.24 ms with one shared manifest and from 36.96 to 26.45 ms with 160 distinct manifests, with exact selection equality in every pass. This measures metadata selection only, not archive streaming or restore throughput. Reproduce with `cargo test --release --locked --lib snapshots::tests::portable_manifest_read_comparison -- --ignored --nocapture`; raw results are in `../../research/exchange/PROJECT_MANIFEST_REUSE_RESULTS.csv`.

Restore registers each verified canonical manifest and physical binding once and reuses prepared inserts. It still checks every restored Snapshot row and retention pin and publishes readiness only after all checks. On ext4, six interleaved optimized restores of the same 160-Snapshot, eight-repository, two-ref archive fell from 231.76 ms to 184.14 ms median. Every restore produced the same receipt and passed a separate deep all-ref check outside the timed region. The baseline was the exact 549e132 Linux full build; this is a small-archive result, not a general disk prediction. Raw rows: `../../research/exchange/PROJECT_ARCHIVE_RESTORE_RESULTS.csv`. Run `python3 tests/bench/project_archive_restore.py --baseline OLD_BINARY --candidate NEW_BINARY --scratch DIRECTORY`.

If the Project is still local, use `ravel --at PROJECT project bundle-delta-live base.ravel --into next.rvdelta` to write the same supported increment format without staging or reading back a full target archive. It selects all published refs in one read transaction (choose the primary with `--primary`), verifies every live object as in a full export, and checks that every borrowed framed record matches the base. It still reads the base and verifies the live sources; it cannot use a missing source as a fallback or accept a different logical Project. The exact base is required for expansion.

The two-repository offline restore fixture produced a 3,472-byte direct increment for the same 1,053,297-byte target. With the original sources moved away, both creation methods independently reconstructed the exact same byte sequence. A process exit before publication exposed no increment; retry worked without replacing existing files.

On ext4, six interleaved optimized CLI pairs compared full target export plus file-based increment to direct creation. For 64 × 1 MiB with one edit, the median was 274.0→129.5 ms and staging avoided a 68.17 MB full target; direct output was 1.05 MB. For 1,024 × 4 KiB with eight edits it was 54.0→35.4 ms, and for 32 × 1 MiB with every file edited it was 328.0→133.0 ms. The full history is retained, so the all-edited workload can still borrow prior revisions. Exact target identities matched in all 18 pairs, and each corpus independently passed byte comparison and an offline deep restore check. Reproduce with `python3 scripts/project-delta-holdout.py RELEASE_BINARY SCRATCH_DIRECTORY`; raw rows are in `../../research/exchange/PROJECT_DELTA_LIVE_RESULTS.csv`.

To recover or rehearse from the increment without writing a full archive first, use:

```sh
ravel project verify-bundle-refs next.rvdelta --base base.ravel
ravel project restore-refs next.rvdelta --base base.ravel --into recovered
```

The streaming path uses the same bounded range/checksum reader as explicit expansion, then the same object, graph and ref-installation checks as ordinary full restore. A wrong base refuses before creating a Project. Bad data detected after staging, or a cut just before publishing readiness, can leave an incomplete directory; it cannot be opened as a Project. Retrying uses a new destination. Dry-run verification removes its scratch. Expansion is still available if a separate exact full archive is useful.

Interleaved ext4 pairs compared expand-then-restore against direct restore of the same thin artifact, with independent deep verification after each timed run. One-edit 64 MiB history: 508→310 ms median (six of six faster); all-edited large-file control: 431→281 ms (six of six). The 1,024-small-file case was noisy (four of six faster), where fresh pool writes dominate. All exact receipts and both named refs matched. No claim of faster restoration for every corpus. Raw rows: `../../research/exchange/PROJECT_DELTA_RESTORE_RESULTS.csv`; rerun the same holdout with `--restore`.

Freshly restored Project members now batch **directory** barriers while each independent repository is still initialization-locked and has no ready marker. File data and exact object bytes are verified and individually synced as before. A member flushes every touched shard and the objects directory, checks its complete archive closure and exact pins, and only then becomes ready. Existing repositories, shared pools, ordinary native bundles and S3 object installation retain their immediate publication barriers. An actual process cut with a populated staged object left the member unopenable and a clean retry verified the exact bytes.

Using the same thin input and direct restore on both optimized binaries, six alternating ext4 pairs at 1,024 × 4 KiB reduced median 2.67 to 0.84 s (all six). Two larger-file controls were more variable: 297→252 ms and 302→250 ms (five of six each). Independent deep verification matched both restored refs every time. This evidence covers process interruption, not simulated power loss. Raw rows: `../../research/exchange/PROJECT_RESTORE_POPULATION_RESULTS.csv`. To reproduce, run `python3 scripts/project-delta-holdout.py CANDIDATE SCRATCH --restore --baseline OLD_BINARY`; old binary in this comparison was exact 27c4af3.

### Review a draft offline

```sh
ravel project change-set export-review draft --into review.rvreview
ravel --json project change-set read-review review.rvreview --patch
```

Export one frozen draft with up to 32 selected members. The capsule
contains its published base Project archive, selected immutable revision
records and an exact native increment per member. The offline reader
checks the archive, selection, base Snapshot and each component binding,
then renders the same mounted review in disposable scratch. No source
checkout or current Project is required. Use `--scratch DIRECTORY`
for the temporary archive and native objects.

This is a review file, not an editable draft backup, signature, execution
approval, or publication. It neither imports Change Sets nor advances
a user ref. Ordinary Project archives still have their original scope.
The native sections are limited to 2 GiB and scratch must also hold the
restored objects. A new output is published without replacing an existing
file. Normal refusal removes scratch.

[The offline dogfood](../../research/exchange/OFFLINE_DRAFT_REVIEW.json)
used 263 real ripgrep Commits and a 10 MB opaque asset. Both mounted
rows matched the live draft exactly with both owners offline. The reader
refused damaged bytes and a well-formed capsule with mismatched native
member increments without presenting a review.

### Send a smaller follow-up review

```sh
ravel project change-set review-delta earlier.rvreview next.rvreview --into next.rvdelta
ravel project change-set expand-review earlier.rvreview next.rvdelta --into next.rvreview
ravel project change-set read-review next.rvreview --patch
```

Both reviews must name the same exact base Project Snapshot. The
delta borrows byte-identical sections from the specified earlier file.
Expansion needs that exact earlier file, not a checkout or an equivalent
base snapshot. It writes the complete target bytes into a new file only
after verifying the target checksum. Use the ordinary reader to verify
its native history and review rows. This saves transport bytes, not the
scratch needed for a complete expanded review.

In the [real two-owner fixture](../../research/exchange/OFFLINE_REVIEW_DELTA.json),
an app-only edit reduced the next 28,502,323-byte review to 6,666 bytes.
After edits to both owners, the delta was 20,288,941 bytes instead of
38,644,653 bytes. Every reconstructed archive was byte-identical and
produced the same checked review. Keep the earlier review to expand a
delta; the complete capsule is still the standalone route.

### Open the proposed files without installing a Project

`ravel project change-set materialize-review review.rvreview --into NEW_DIRECTORY`
first checks the complete capsule. It then writes the proposed files at
their recorded mounts, alongside unchanged components from the exact base.
The result is a plain directory, not an editable draft, a writable Project
workspace or a published Snapshot. Existing output is never replaced.

[The independent fixture](../../research/exchange/OFFLINE_REVIEW_MATERIALIZATION.json)
checked all 335 files and executable modes with all three original
repositories offline. It used a 242-Commit native history, an edited
opaque asset and an unchanged configuration repository, and refused an
occupied output directory.

### Explicit budgets for local Project object banks

`remote project-push`, `remote project-clone` and `remote project-fetch`
accept `--byte-budget BYTES` on a filesystem object-bank route. The
usual 2 GiB decoded budget remains when omitted. Push and fresh clone
charge the logical contents of the selected repository closures,
including records shared between independent repositories. Fetch charges
actual missing decoded objects across all bound pools, not a separate
allowance per component. Existing/reused content still receives the
complete exact verification.

An insufficient budget cannot publish a bank ref, expose a partial
clone, or advance a tracking ref. A push or fetch may retain already
verified immutable objects for a subsequent retry. No source authority
or protected Project approval is transferred. This option does not raise
legacy archive wire limits or S3 provider limits.

The [two-history holdout](../../research/exchange/PROJECT_BANK_WIDE_REAL.json)
moved 2,248,778,492 logical bytes across Ravel and QOI with a 3 GiB
budget. Fetch copied 2,164,262,242 newly required bytes, left the
published Project alone, and passed independent deep checks. The
original inputs were offline during restore; the smaller budget
left push, clone, and tracking publication untouched. Reproduce
with `scripts/project-bank-wide-holdout.sh`.

### Selectively restore a wide component into a packed repository

A filesystem `remote project-clone-component` can receive the exact selected
component with `--packed --byte-budget BYTES`. This exposes one independent
native repository only after verifying its typed history and the exact
Snapshot tree. It needs neither sibling bodies nor their original
repositories. Ordinary and S3 component restore defaults are unchanged.

In the [two-history fixture](../../research/exchange/PROJECT_COMPONENT_PACKED_WIDE_REAL.json),
the selected Ravel history alone needed 2,237,423,676 decoded bytes.
A packed receiver restored 8,152 objects with both source repositories
offline, passed deep verification, and materialized a 2 GiB-plus file
byte-for-byte. The default and smaller budgets exposed no destination.
Reproduce with `RAVEL_SELECTED_PACKED_BYTES=2155872256` and
`scripts/project-bank-wide-holdout.sh`.
