# Ideas pending evidence

Keep storage representation research separate from logical identity. Compare immutable packs against the loose baseline on actual and holdout histories after canonical objects exist.

- Packed reads: test a bounded positive locator for multi-object scans against point lookup, cold-open and large/disjoint controls. Any cache must read through on misses so new publications become visible and preserve verification and first-owner selection. Compare per-pack fan-out and codecs on real source, executable, SQLite, archive and random holdouts.

## Deferred engineering decisions

- **Alternate exact text alignment (held).** On 320 independent real
  file triples, seven newly clean candidates matched neither Git alignment
  exactly. A smaller conflict count is not a correctness claim. Test
  separately proven structural anchors instead of enabling transport-
  independent text heuristics. [Replayable result](../research/vcs/EXACT_ALIGNMENT_HOLD.md).

- **Offsite archive follow-up.** The native immutable publisher,
  whole verification, and selected range retrieval are shipped.
  [Whole verification](../research/exchange/PROJECT_ARCHIVE_OFFSITE_WHOLE.json)
  and [selected controls](../research/exchange/PROJECT_ARCHIVE_OFFSITE_PROJECTION.json)
  record their separate scopes. Remaining questions include optimizing
  provider costs for widely separated frame reads and reducing temporary
  canonical bytes during whole family-source verification. Retain the
  independent expected identity and full archive proof in any replacement.

- **Tree enumeration locality.** Decoded-tree caching within one merge correctly preserved independent mount depth and path checks. First-touch admission helped shared histories (36.1 to 28.3 ms) but retained 4.19 MB on the disjoint control and won only one of eight disjoint comparisons. Two-touch admission avoided retained decoded rows on disjoint input but still did not establish a non-regression. No default was enabled. Revisit with a cheap verified structural-overlap gate and real multi-repository ancestry traces.
- **General shared-pool collection.** Guarded pools now compact exact duplicates, release backed-up explicit loose cohorts, and rewrite mixed packs with a caller-provided verified survivor subset. Neither an advisory census nor unguarded owners confer deletion authority. Future unified collection must fence every supported reader and writer, retain complete typed roots and recover through interrupted route changes; automatic selection and online in-place moves stay deferred.
- **Further Git interoperability.** Complete local SHA-1/SHA-256 exchange is now qualified, including packed real histories. [Scope and exact receipts](../subsystems/exchange/GIT_EXCHANGE.md). Remote/lazy Git semantics, signed annotations and unsupported local layouts still have no implied compatibility. Treat each as a separate interoperability problem.
- **Project remote increments at wider scale.** The native S3 bank has exact incremental publication, offline restore and verified segmentation. The explicit wide standalone profile is independently qualified beyond 512 MiB on native Windows RustFS. Still compare batched witness discovery on very wide inventories and restartable verified download staging. Offline archive increments do not authorize live refs.
- **In-place retirement after fresh packed receivers.** Fresh full-bundle packed restore now fences older readers before publishing a new directory; it never changes an existing pool. An old process already holding an open live pool is a different problem. Any future migration requires all-reader and writer coordination plus complete frozen root proofs. Charge temporary space as well as retained bytes and test destructive steps only on disposable fixtures.
- **Retained depth-one deltas.** Newest-first endpoint deltas materially reduced allocated source history, but higher verified-read cost, a mixed-pin source reversal and ELF retained-anchor regressions rule out a default. Use observed pin lifetimes and charge whole anchor reads and retained bytes before considering an archive format. [Exact R37 holdout](../research/storage/RETAINED_DELTAS.md).
- **Segmented S3 fast confirmation.** Standalone bodies now reuse unchanged 8 MiB immutable parts on push, but verify each existing part by reading its bytes. Compare a pinned provider witness catalog against full GET verification, including overwritten/missing parts, two publishers, stale or weak provider witnesses, and forked branches. Keep the direct verified path when evidence is unavailable. Partial working trees and implicit remote fault-in are not enabled.
- **Physical metadata transfer.** Keeping an already-encoded loose Commit/Tree reduced actual tmpfs CPU, but ext4 clone time and CPU regressed. Keep the existing writer; revisit only with an I/O-accounted buffered copy or independently qualified packed metadata layout. [Untaken patch and exact pairs](../research/exchange/METADATA_TRANSFER.md).
- **Isolated-kernel copies.** The 1 MiB Linux `copy_file_range` candidate reduced CPU in some real-archive runs but did not improve wall latency and regressed mixed ext4 in six of eight pairs. Default remains the buffered stream. See [raw evidence and untaken patch](../research/ci/ISOLATED_FILE_COPY.md).
- **Checked query suffix locality.** Per-depth exact reuse won 8/8 on synthetic shared and missing paths but did not establish a repeatable real-CLI gain; the real nested miss regressed. No default change. [Source patch and all receipts](../research/vcs/QUERY_SUFFIX.md).
- **S3 selected-write coalescing.** A 256 KiB output buffer did not reliably improve the 63 MiB Project case and was held. Retest only with a demonstrated write-bound workload or a different filesystem/network shape. [Evidence and runnable patch](../research/exchange/S3_BOUNDED_OUTPUT_BATCH.md).
- **Already-canonical S3 metadata hashing.** Hashing the verified canonical wire bytes avoided a second canonical encoding, but real 8,192- and 32,768-path trials did not show stable CPU or RSS improvement. Keep current verification; revisit with an independently measured allocation-bound Tree path. [Patch and raw provider evidence](../research/exchange/S3_NATIVE_METADATA_HASH.md).
- **Linux filesystem-restricted native tasks.** The local runner returned ENOSYS for an unprivileged Landlock ABI query. Keep native host execution explicitly trusted; the optional Docker provider is independently qualified. Revisit with an enforcing runner, hard-required filesystem rights, no unintended inherited handles, and a separate networking policy. [Probe and captured result](../research/ci/LANDLOCK_HOST_PROBE.md).
- **Windows topology beyond ordinary files and directories.** Native NTFS now qualifies anchored no-replace transitions, including interrupted switch and append-only undo/redo for a file and subtree. This does not admit junctions or in-place symbolic link manipulation. Treat future explicit link support separately: preserve exact reparse type and selected destination authority without loading targets outside the proved tree.
- **Beyond exact same-format Git signature material.** Signed commits and
  annotated release tags now round-trip in their original Git object
  format. [Signed release tag evidence](../research/exchange/GIT_SIGNED_RELEASE_TAGS.json).
  Additional metadata combinations, cross-format behavior, and a user's
  key-trust policy are separate questions. Never infer trust from storing
  the original bytes.
- **Combined small metadata reads.** Keeping a bounded exact wire buffer was correct but did not reliably speed full verification; the real ripgrep repeat regressed. Keep the admitted codec-context-only reuse. [Reproducer, held patch and raw samples](../research/storage/METADATA_WIRE_HOLDOUT.md).
- **Prepared Project restore metadata.** Fixed SQLite readback and reusable verified manifest layouts reduced some warm CPU and memory, but the real long ext4 repeat regressed despite exact receipts. Keep the ordinary reader and revisit only after profiling its private installation cost. [Patches and four exact cohorts](../research/project/PROJECT_RESTORE_SQL.md).
- **Exchange metadata reuse.** Retaining raw checked Gitoxide work buffers slowed real ext4 import; one-pass validation did not establish a whole-Project S3 gain despite selected-component promise. The wider receivers stay unchanged. [Exact held variants and datasets](../research/exchange/EXCHANGE_METADATA_HOLD.md).
- **Tracked status sibling locality.** Reusing a no-follow parent helped dense directories but short sibling runs paid for revalidation, and a rebound directory could reject the scan. Keep native status unchanged. Revisit only with a long-group admission rule and exact observation semantics. [Replayable patch and matched reports](../research/vcs/STATUS_PARENT_HANDLE.md).
- **Private backup-chain inherited reads.** Replacing one repeated payload read preserved verified publications but gave no repeatable CPU benefit and regressed real ext4 wall time. Keep normal chain checks; investigate metadata/frontier costs only with profiling evidence. [Held patch and exact pairs](../research/exchange/ARCHIVE_CHAIN_INHERITED_READ.md).
- **Verified query exclusions.** Reusing the already verified excluded closure preserved exact repo and Project ranges but delivered mixed real CLI timings. Retain the current evaluator; revisit for large metadata-resident histories only with repeatable end-to-end gains. [Proof and replayable patch](../research/vcs/RANGE_VERIFIED_EXCLUSION.md).
- **Independent reflink workspace copies.** A same-device 8 MiB Linux probe returned `ENOTSUP` on the tested ext4 and tmpfs mounts with untouched empty targets; no production path changed. Qualify a real APFS, XFS or Btrfs host before considering a scoped private large-artifact copy: require distinct inodes and write isolation, reverify the complete destination before publication, and compare allocated blocks and full-workflow timing with buffered copies. Do not infer reflink availability from the OS name. [Kernel interface semantics](https://man7.org/linux/man-pages/man2/ficlone.2const.html), [reproducer](../../../../../scripts/local-reflink-probe.py), [exact probe rows](../research/storage/LOCAL_REFLINK_PROBE.jsonl).
- **Overlapping verified S3 Project parts.** Fresh-only width two with streamed readback reduced actual RustFS median from 577 to 400 ms, won five of six pairs, and kept witnessed retries neutral, but cost 12.1 MiB more peak client memory versus the 8.5 MiB budget. Retain serial by default. Only revisit with bounded buffer/write ownership or on separately justified high-latency workloads; measure full native outcomes and apply the same fresh/witnessed distinction. [Replayable variants and evidence](../research/exchange/S3_SEGMENT_OVERLAP.md).
- **Wider portable edit sets.** Deliberate retargeting can carry a checked
  set onto a verified descendant, checking exact preimages in the same
  independent owners and requiring fresh protection for the result.
  Automatic replay across unrelated histories remains unqualified.
  Evaluate replacing the 32-component detached edit-set envelope with
  the Project membership budget only with bounded scratch and handle
  use; test real large histories, multi-owner contention, process cuts,
  and compatibility before changing its default.
- **Global exact rename candidates for scoped reviews.** Literal names-only review can avoid unopened owners and subtrees because it does not classify renames. Detailed review needs global ambiguity across both endpoints. A checked, independently paged identity-to-path witness could narrow this IO without taking a rename guess or claiming Blob health; qualify global duplicate, moved mount, missing sibling and metadata overhead controls.
- **Runtime artifact reclamation.** Explicit pins and portable pin backups now keep named outputs independently of a Run and recover without the source Runtime. The census remains advisory: cache/import manifests without an active Run can still have consumers. Destructive collection needs a Runtime-specific publication and reader fence, root accounting for all roles, and interruption-safe local reclamation. Do not promote an unobserved role into deletion authority.
- **Complete segmented S3 receive.** A non-resumable streaming reader reached its part check at EOF and failed two existing native contract tests, including no emission from an invalid part. Preserve the whole-reader contract and existing resume behavior; do not infer clone results from successful selected exports. [Held patch and disposition](../research/exchange/S3_WHOLE_SEGMENT_STREAM_HELD.md).
- **Artifact parent handle reuse.** Reusing adjacent verified parents did not help the 92-sibling target on the native-metered ext4 CI artifact fixture. Keep ordinary atomic output; revisit only with an observed descriptor-operation bottleneck. [Held patch and exact pairs](../research/ci/ARTIFACT_PARENT_GROUP.md).
- **Checkout-free warm task projection.** The one-large-input candidate preserved exact full DAG receipts but produced only 7–8% median warm and disjoint wall gains with mixed controls. The old checkout path remains. Profile full verified source acquisition before testing a broader design. [Retained patch and pairs](../research/ci/DIRECT_PROJECTION_REPLAY.md).
- **Grouped metadata recovery and point reads.** Fresh packed filesystem clones can use the checked grouped layout; an ordinary archive remains the independent recovery route. The disposable index reconstruction matched all original bytes and retained objects for two histories and a loose successor. Prove coherent owner capture before offering operational recovery. No live pool relayout or generic index repair is implied. [Reconstruction proof](../research/storage/METADATA_INDEX_RECOVERY.md). [Native receiver proof](../research/storage/GROUPED_METADATA_RECEIVER.md).
- **One-read small grouped metadata.** Exact <=4 KiB coalescing won many graph pairs but gave only 5–9% median wall improvements in grouped cohorts and worsened the ordinary loose point/memory controls. Keep the current reader. [Replayable trial and raw data](../research/storage/METADATA_SMALL_WIRE.md).
- **Writable Project proof reuse.** Compared exact same-layout initial ref and worktree proof coalescing; the wider Project cases were inconsistent in wall time and used roughly 12–13% more peak memory. Keep existing native provision and recovery paths. [Exact controls and patch](../research/project/PROVISION_EXACT_PUBLICATION.md).
- **Sparse staged comparison overlay.** Comparing only index overrides while retaining full Tree projection helped sparse wide staging, but the other real cohorts did not clear the admission bar. No runtime change. [Replayable patch and matched controls](../research/vcs/STAGED_DIFF_OVERLAY_HOLD.md).
- **Log decoder reuse.** Whole DAG and selected paths benefited on real histories, but ripgrep loose misses reversed and one-entry loose reads repeatedly slowed in controls. Keep the existing reader; qualify a grouped, non-point-only scope separately. [Exact replay and raw measurements](../research/vcs/LOG_DECODE_REUSE.md).
- **Ordinary clone verification fold.** The single exact destination walk preserved receipts and process recovery but reversed real-history controls and slowed the 72 MiB case. Keep ordinary publication unchanged; profile copy/flush, ref verification and worktree materialization separately before another variant. [Replayable experiment](../research/storage/PLAIN_CLONE_INITIAL_INVENTORY.md).
- **Wider ordinary clone writers.** Eight disjoint shard workers sped up ripgrep, but Ravel's overall median was slower with 31% more CPU. Four stays the default; revisit only with an explicit I/O/workload policy and neutral controls. [Width sweep and reproducer](../research/storage/PLAIN_CLONE_WIDTH.md).

- **Native dense Git packing.** Direct bounded bare packing shipped with
  exact QEMU and two smaller controls. Existing Git recompression can
  produce much smaller retained archives without starting from loose files.
  A built-in delta encoder or automatic trusted Git pass is not enabled;
  justify it with realistic large-history gains, bounded memory, and equal
  exact-fsck evidence before adding another mode.

- **Packed S3 metadata bodies.** Paged catalogs already avoid most control
  traffic for narrow paths. Packing the bodies might reduce request count
  on whole restores, but a real-history model shows several MB of
  overfetch if a path must read all neighboring bodies. Test independent
  verified ranges and bounded batch restore against exact object-by-object
  transfer; preserve conditional publication and selected-path failures.
  [QEMU controls](../research/exchange/S3_PAGED_PROJECT_MODEL.md).

- **Packed Git export verification placement (held).** Deferring early Blob
  verification to the independently checked pack writer preserved exact output
  but slowed both real histories. Revisit only if a materially different
  pack/object-reader design avoids additional physical reads.
  [Variant and paired evidence](../research/exchange/GIT_PACKED_SINGLE_VERIFY.md).

- **Hydrated LFS inputs in protected builds.** Detached hydration verifies
  content today. If this composition becomes a pipeline input, bind the
  hydration policy and explicit object-store identities to the action key
  and attestation. A cached run using raw pointer files must not approve a
  hydrated build, and source exchange must never fetch implicitly.

- **Beyond checked native links.** Checked Linux/macOS staging and the
  supported journal transitions are shipped.
  [Recursive stage receipt](../research/vcs/RECURSIVE_SAFE_LINKS_RIPGREP.json).
  Native Windows can observe and stage checked relative links and
  publish them to a detached output with link privileges. A literal
  export is not a native symlink claim. In-place Windows link
  transitions, arbitrary link chains, and directory spelling changes
  still need exact interruption and replacement checks.
  Missing-link restore can use the exact staged overlay and rechecks
  its index generation before publishing. For large directory targets,
  measure the cost of a checked target projection separately from full
  overlay enumeration without losing traversal or target-kind checks.

- **Duet merge follow-ups.** Recursive bases, pending status, long-text merging
  and uniquely exact ordinary-file moves now have focused native coverage.
  Linux checkout admits same-parent spelling changes with independent endpoints
  and no directory pruning. Both operation orders survive five process cuts.
  Similarity-based moves and general case-folded renames remain outside
  the qualified merge path. Checked Windows file/directory topology has
  separate journal tests.

- **Large shared-clone primary projections.** The incremental bridge now
  safely copies only primary records into a private object view and uses
  explicit donors, never the configured alternates. The real shared
  ripgrep case copies just 2,299 stored bytes. For a clone with many
  large local-only packs, measure a capability-bound immutable
  projection against this copy and a Git dissociated clone. Do not
  reopen path-named alternates while resolving an active object.


- **Seekable compact Project archive layout (held).** On independently
  pinned Ravel and QOI histories, 8 MiB frames decoded 53.64 MB instead
  of 259.88 MB for four exact files, but expanded the stored backup
  from 15.89 to 20.41 MB even before a production format. Smaller frames
  traded away more compression. Revisit with a paged catalog and
  content-aware frame assignment, not a new default today.
  [Reproducer and raw receipt](../research/exchange/PROJECT_ARCHIVE_SEEKABLE_GEOMETRY.md).

- **Persistent path-sparse editing.** Exact mounted-path manifests and
  portable edit slices support an independent narrow export and checked
  reapplication today. A persistent writable sparse checkout would also
  need an explicit record of which committed paths were never
  materialized. Do not infer a tracked deletion from an absent sparse
  path. Compare an index overlay against a full workspace through
  concurrent edits, dirty files, shape transitions, and interrupted
  widening before considering it a default workspace mode. Compare
  [Git's sparse directory entries](https://git-scm.com/docs/sparse-index.html)
  to an overlay keyed by Ravel's exact pinned Tree, and
  [Jujutsu's design for versioned sparse patterns](https://docs.jj-vcs.dev/v0.30.0/design/sparse-v2/)
  to a selection receipt that survives rollback. For each candidate,
  verify that explicitly staged data is visible even outside the current
  materialized selection.

- **Native executable closure evidence.** A selected platform command
  and its committed file inputs are not a proof of all host tools.
  In particular, a hash of a currently resolved PATH entry does not
  prove the process used that inode or its original runtime libraries.
  Compare sealed static executables, verified dependency artifacts and
  OCI image identity separately. Require useful offline verification,
  no inherited tool substitution, and no claim that a trusted host
  runner has become a sandbox.

- **Wider verified donors for sparse exchange.** Selected S3 workspaces
  already reuse independently checked repeated large bodies. A separate
  mechanism could admit a checked local donor across interrupted
  sessions or different Projects. Measure dense duplicates, disjoint
  inputs and small scopes, and retain exact output modes, receiver
  memory bounds and atomic publication.
