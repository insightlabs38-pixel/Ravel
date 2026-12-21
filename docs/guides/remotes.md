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
first. `remote clone --no-checkout` creates a fresh independently
verified history without trying to create all working entries. Add
`--packed` when the receiving binary supports the corresponding packed
storage format; `--reuse-pack` can copy an exact verified compatible
pack rather than reconstructing it. These choices do not change the
selected revision.

For a Project, the corresponding operations are `remote project-push`,
`remote project-clone`, and `remote project-fetch`. Use a recorded
Project ID plus the exact expected Snapshot on the receiving clone.
The local remote's `main` name and the Project's local published
`main` are separate. Fetch records an explicit tracking name and does
not update the receiving Project's published Snapshot.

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
