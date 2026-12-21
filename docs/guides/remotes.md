# Filesystem and S3 remotes

Ravel supports two kinds of native exchange: a filesystem remote
identified by a directory, and an explicitly configured S3-compatible
remote identified by an endpoint, bucket, and prefix. Neither is a Git
remote. A remote can hold immutable objects that have not been published
under any ref, and a ref update can require an independent expectation
about its current value. Receiving history does not have to advance
your branch or edit your checkout.

## Start with a filesystem remote

In a disposable parent directory, begin with a native repository called
`notes` that contains a commit. Use a separate directory path for the
remote and another new location for the receiver:

```sh
ravel --at notes remote init "$PWD/exchange"
ravel --at notes remote push "$PWD/exchange" --from main --branch main
ravel remote head "$PWD/exchange" --branch main
ravel remote clone "$PWD/exchange" --branch main --expect-head COMMIT --into "$PWD/peer"
ravel --at peer verify --deep
```

Use the exact native Commit ID reported by the publication for
`--expect-head`. The first publish to a new ref omits `--expect`;
subsequent updates give the expected remote head explicitly. Ravel
admits a fast-forward under that check, not an unconditional overwrite.
If the remote differs from the expected value, compare histories and
decide how to reconcile them before issuing a new push.

Use `remote fetch --into NAME` to receive into a new inactive tracking
branch without changing working files. `remote pull` is the separate
guarded fast-forward worktree operation; inspect your working state
first. An ordinary filesystem clone can reuse existing compact
source packs when their complete, nonoverlapping contents cover the
exact Blob set on the active routes and materially reduce storage.
An unrelated pack elsewhere in the bank is not a reason to give up
the savings. A required superset pack, loose shadow, or insufficient
savings keeps the ordinary loose path. Use `--loose` when the
destination must remain compatible with a reader without the packed
layout.

Use `remote clone --no-checkout` or `remote s3 … clone --no-checkout`
for a fresh verified repository without working files. This also
recovers histories whose pinned tree is not a supported working checkout,
such as an unbound Git submodule pin. Storage selection is independent:
choose `--loose` or `--packed` for a filesystem receiver when appropriate.
`--packed --reuse-pack` explicitly requests exact pack reuse when
possible instead of re-encoding it.
All modes verify the receiving repository before it becomes visible.
They retain the same revision and do not change the source storage.

On hosts that can create native links, a fresh filesystem or S3 working
clone can preserve checked relative file and directory links. Their
targets must be ordinary entries within the exact pinned tree.
A missing target or a host refusal leaves no visible checkout.
Use a supported history-only restore when working files are not needed.
This does not expand the in-place pull policy. The [ripgrep and RustFS evidence](../internal/development/planning/research/exchange/NATIVE_REMOTE_CHECKED_LINKS_RIPGREP.json)
checks real filesystem and S3 working clones, including a resumed
64 MiB-plus payload with no repeated part downloads.

In a [matched Ravel history test](../internal/development/planning/research/exchange/ADAPTIVE_LOCAL_CLONE_EXACT_PACK.json),
the automatic receiver used 57.4 MB of allocated pool storage instead
of 206.9 MB, with identical working files. Small QOI and seeded
high-entropy controls kept the same loose allocation. The QOI
preflight added about 66 ms to the measured median.

A [two-pack Ravel history holdout](../internal/development/planning/research/exchange/ADAPTIVE_LOCAL_CLONE_PACK_COVER.json)
also left an unrelated QOI pack unmoved. The same 188.6 MB decoded
transfer and exact working tree used 57.4 MB of allocated pool storage
instead of 223.7 MB. Ordinary clone median was 6.38 s versus 10.63 s
before this change, across three interleaved runs per route. The result
does not imply that recompressing a new pack is always faster.

Live native filesystem push and fetch also preserve an incoming Blob
that the receiver already holds in a verified pack. Ravel still checks
the source and the retained copy, charges the full logical transfer
budget, and refuses a damaged record. In a
[QOI workload carrying a real Ravel distribution archive](../internal/development/planning/research/exchange/LOCAL_RECEIVER_PACK_RETENTION_QOI.json),
the receiving pool added 16 KB instead of 14.14 MB. An unrelated-pack
control wrote the same bytes on both routes.

For a Project, the corresponding operations are `remote project-push`,
`remote project-clone`, and `remote project-fetch`. Use a recorded
Project ID plus the exact expected Snapshot on the receiving clone.
The local remote's `main` name and the Project's local published
`main` are separate. Fetch records an explicit tracking name and does
not update the receiving Project's published Snapshot.

For a checked working view instead of a native clone, use
`remote project-export-workspace`. Both filesystem and S3 forms accept
`--paths-from PATHS.txt` for a literal mounted-path manifest with one UTF-8
path per line. Pass the expected Project and Snapshot, select an unused
output directory, and use `--paths-byte-budget` only to change the
admission allowance on the manifest itself:

```sh
ravel remote project-export-workspace "$PWD/exchange" --project PROJECT_ID \
  --expect-snapshot SNAPSHOT --paths-from PATHS.txt --into "$PWD/view"
```

No refs or writable checkouts are created. The manifest receipt uses the
same selection digest as a local Workspace export. In the
[2,200-file filesystem and RustFS rehearsal](../internal/development/planning/research/exchange/REMOTE_WORKSPACE_PATH_MANIFEST_RUSTFS.json),
both receivers produced the same paths and contents with the original
owners offline. RustFS fetched 185,389 bytes of selected objects and
about 2.44 MB of the paged catalog; it did not download the shared unselected
large Blob.

## Configure an S3 endpoint and check its capabilities

Use a full build with the `s3` feature. Choose an explicit endpoint you
control and a prefix reserved for Ravel. The adapter reads
`AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` from the environment,
and uses `AWS_SESSION_TOKEN` when supplied. `--region` selects the
signing region; the CLI default is `us-east-1`. Do not put actual
secrets into shell history, committed pipeline definitions, or backup
receipts.

After configuring credentials and an existing bucket, validate both
conditional write guards on a disposable prefix:

```sh
ravel remote s3 --endpoint "$ENDPOINT" --bucket "$BUCKET" --prefix "$PREFIX" \
  probe-conditional-writes
ravel remote s3 --endpoint "$ENDPOINT" --bucket "$BUCKET" --prefix "$PREFIX" init
```

The probe writes a disposable object to diagnose provider behavior;
it is not a read-only listing. The initialization uses the conditional
requirements needed for publication. A compatible hostname, a working
GET, or the ability to write an ordinary object is not proof that a
provider enforces both creation and replacement conditions. If the
provider refuses that contract, do not bypass it: use a verified
read-only mirror where supported, or a provider qualified for writes.
The isolated ZeroS3 route is explicit via `remote zeros3 --program
PATH` and checks the trusted local executable before using the
configured S3 exchange.

RustFS and the tested isolated ZeroS3 endpoint supported the exercised
conditional publication paths. Garage read-only restore succeeded for
explicitly pinned immutable data in qualification, but the tested
provider did not qualify for conditional publication. These are
operation-specific results, not a claim that all S3-compatible hosts
have identical behavior, and not blanket AWS compatibility.
The [evidence table](../reference/research.md) distinguishes these
fixtures from the local filesystem measurements.

## Name an offsite artifact recovery point

An uploaded artifact pin backup has an immutable identity. You can
also bind a channel name after the exact backup has been fully
verified and uploaded. Create an unused channel by omitting the
previous ID. To move an existing channel, assert the exact backup it
currently names:

```sh
ravel remote s3 --endpoint "$ENDPOINT" --bucket "$BUCKET" --prefix "$PREFIX" \
  pin-backup-push ./current-backup --expect NEW_BACKUP --channel releases/current \
  --expect-channel KNOWN_PREVIOUS_BACKUP

ravel remote s3 --endpoint "$ENDPOINT" --bucket "$BUCKET" --prefix "$PREFIX" \
  pin-backup-channel releases/current
```

The conditional final write prevents two publishers from replacing the
same observed channel. Prior backups remain independently recoverable
by ID. Failed or competing updates can leave reusable immutable
objects, but they cannot expose an incomplete channel destination.
A channel lookup reads mutable metadata, not the backup payload and
not a release approval. Use the independently expected exact backup
identity when restoring, even if the friendly channel moves again.
The [RustFS tests](../internal/development/planning/research/exchange/S3_ARTIFACT_CHANNEL_RUSTFS.json)
exercised competing updates and process exit. An independently
seeded [Garage mirror](../internal/development/planning/research/exchange/S3_ARTIFACT_CHANNEL_GARAGE_MIRROR.json)
could read and recover the existing channel but correctly refused
new channel publication. Existing immutable data does not make a
provider safe for mutable writes.

## Pin the receiving scope

Choose a whole restore only if you need whole history. The remote also
offers metadata inspection, selection by Project component, and narrow
file exports:

- `project-describe` shows exact component pins without downloading
  object bodies. An inspection is a planning receipt, not proof that
  the fetched source graph is complete.
- `project-clone-component` restores one nominated component without
  transferring sibling repositories. Use the Project and expected
  Snapshot for repeatability, then check that component's history.
- `project-export-paths` and `project-export-workspace` restore
  exact selected paths or components into a fresh plain directory.
  They do not create authoring repositories or verify omitted bytes.
- `project-bank-pin` captures an exact immutable bank reference for
  a supported independent mirror. Provide its identity separately;
  the mirror's current ref name is not the authority for that pin.

For large transfers, differentiate the logical decoded admission
budget from the actual transferred bytes. A shared part can back more
than one logical output. A small selection may still need to fetch
the enclosing verified storage part. A checked range feature can
admit narrow reads when the reader already has the correct verified
layout identity and corresponding witness; an unchecked byte range
alone is not proof about the rest of that Blob.

When an operation supports `--resume-dir`, keep it private and bind
reuse to the exact transfer. Verified parts can be reused after an
interruption; a related ref at a later commit must not inherit
unverified bytes from an older transfer. `--resume-read-only` asks the
operation to reuse an existing supported seed without writing to it.
Use a separate destination for the final output. The byte-budget flags
on a resume or a selected restore do not grant permission to accept
wrong source or output IDs.

## Keep exchange separate from approval

Remote transfer can provide the objects and exact proposed composition
required by a new consumer. It does not make the sender's trusted-host
configuration, provenance policy, or old CI approval authoritative
for the consumer. After fetching a Project, inspect tracking and
published refs independently. Reconcile with the expected local and
incoming Snapshots, then use the receiver's own exact protected-Run
workflow when publishing. See [backup and recovery](recovery.md) for
immutable artifact and release snapshots that intentionally do not
move a remote ref.
