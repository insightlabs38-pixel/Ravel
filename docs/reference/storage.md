# Object storage and integrity

The native store separates **logical identity**, **physical
representation**, and **retention**. A native Blob is content with a
typed identity. A Tree names child objects and file modes. A Commit
names a Tree, ordered parents, and metadata. A branch has a mutable tip
but is not itself a stored Blob or Commit. A content address tells the
reader what bytes to expect; the ref or another documented root tells
the system why those bytes must remain available.

Repository metadata, including staging, refs, mutable journals, and
retention state, is not a raw copy of the object pool. Projects maintain
their own metadata and prove the independent repository pins used by
a Snapshot. Removing a loose object file because it is absent from one
branch walk can therefore damage another component, a staged change,
or a pending Snapshot. Use the maintenance interface rather than
editing physical files.

## Loose, packed, and grouped representations

The simple store uses individual files for immutable objects. This
makes exact objects easy to inspect and avoids building a new pack for
every small write. At scale, directory and inode costs can dominate
many small payloads. A packed representation collects several logically
independent objects into verified storage, together with an index that
identifies their members. Compact packs can reduce bytes stored at the
cost of writing or decoding frames. A newer grouped metadata format can
avoid a separate loose file for every Commit or Tree in eligible data
sets. An object keeps its logical ID regardless of which admitted
representation supplies it.

A pack obtained through interchange is not automatically a trusted
active pool route. Verify the index and payloads. `pack attach` can add
a checked route to a repository, keeping loose copies. Repacking changes
the active representation but does not authorize removing older
physical copies. `pack verify --recover-index` explicitly tests
rebuilding a damaged index in memory; it does not repair or overwrite
the pack. `pack hydrate` can restore exactly identified Blobs without
changing refs.

```sh
ravel pack from-revision tag:baseline --into ../baseline.rvpack --compact
ravel pack verify ../baseline.rvpack
ravel doctor --storage
ravel verify --deep
```

A pack of Blobs is not a complete repository backup: it does not by
itself contain the associated Commit/Tree ancestry, ref names,
working bytes, or Project metadata. Keep a verified recovery image or
archive for the required roots when the goal is to recover a usable
repository.

Not all binaries can read every compact layout. Format floors prevent
older readers from silently misunderstanding representations. Check
before converting a pool shared with older installations, and test a
fresh recovery with the intended receiving binary. The physical
reductions measured in the [research evidence](research.md) depend on
the repository shape and chosen profile. They do not imply that
packing always improves whole-project latency or peak scratch space.

## Verification scope and resource admission

An ordinary read or inspection answers a bounded question: for example,
whether the expected metadata is readable or whether a pack has the
declared member. Deep verification checks the required payload bytes
and their identities. A scoped tree or archive projection verifies
the selected paths while deliberately excluding unrelated bodies.
These are all useful but noninterchangeable assertions.

| Need | Preferred evidence |
| --- | --- |
| Identify the local physical layout | `ravel doctor --storage` |
| Check byte integrity of one complete retained revision | `ravel verify --deep --revision REVISION --expect-commit ID` |
| Check one pinned tree when parent history is not part of the request | The same command with `--tree-only` |
| Confirm the byte identity of an attached or archived pack | `ravel pack verify PACK`, with the intended source identity separately retained |
| Confirm an independent recovery path | Restore to a new location and verify the expected revision, refs, and bytes with original owners offline |

Budgets have distinct accounting boundaries. Logical object limits
bound graph work, not physical files; reference budgets bound scanned
or selected refs, not Blob bytes; decoded-byte limits reason about the
contents after decompression. A payload may be small on disk but large
when decoded. Raising an explicitly relevant budget does not authorize
other work. Preserve the actual required budget and the expected ID in
a recovery procedure rather than recording an arbitrarily large number.

A transfer that streams verified payloads can admit larger individual
objects without loading all bytes into one buffer. Peak RAM can still
be driven by an index, path set, or graph frontier. Some wide formats
support paging or disjoint groups to bound those costs without making
a large amount of verification implicit. When deciding whether a
workload needs paging or packing, measure both decoded work and
retained state rather than just comparing compressed output sizes.

## Share a pool without sharing ref ownership

An independent machine-local shared pool is explicitly created and
then bound to repositories. For a disposable experiment:

```sh
ravel pool init "$PWD/shared-pool"
mkdir notes
ravel --at notes init --pool "$PWD/shared-pool"
ravel pool status "$PWD/shared-pool"
```

Each enrolled repository retains its own identity and ref state. The pool
can use one checked representation for the same object required by more
than one owner. Enrollment evidence ties maintenance decisions to the
repositories that can depend on the pool. A coincidentally similar
directory is not an enrolled repository. A different machine or a
moved store requires explicit recovery and binding, not modification of
a path in a private database.

Use `pool maintenance-check` to observe guarded exclusive availability,
and `pool maintenance-plan` to inspect exact roots and physical routes
without deleting data. `pool audit` reports storage and observed roots
without claiming the observation authorizes cleanup. An ordinary shared
pool and a guarded pool have different requirements. Guarded retirement
commands explicitly check the appropriate mode, the roots and expected
receipts; they do not work as a background collector for arbitrary
Runtime artifacts or unreachable packed data.

## Checkpoint before reclaiming storage

Create a checkpoint as a separate verified image of an exact enrolled
root set. The appropriate root-set ID comes from the relevant
inspection or preflight; save it separately and do not accept an
unexpected root-set change just to finish the command.

```sh
ravel pool checkpoint "$POOL" --expect-root-set ROOT_SET --into "$BACKUP" --packed
ravel pool verify-checkpoint "$BACKUP"
ravel pool recover-checkpoint "$BACKUP" --expect-checkpoint CHECKPOINT --into "$RECOVERY"
```

Recovery writes a new alternative pool. For relocation or reuse,
`pool check-recovery` can compare an exact checkpoint against the
current enrolled repositories before rebinding; if an owner published or
staged additional data, that newer root must not be replaced by an
older image. A packed writable or guarded-live recovery is an explicit
selection for consumers that understand its format.

When physical reclaiming is appropriate, use only the specific guarded
operation that covers the route or exact quarantined objects. The
quarantine flow can retain recoverable copies and prove that a verified
independent backup covers the recorded objects; it is not permission to
erase any file missing from an advisory scan. Test a recovery with the
original pool disconnected before relinquishing storage you may need.
For ref-preserving backups, incremental offsite exchange, or retained
release outputs, use the [recovery operations](../guides/recovery.md).
