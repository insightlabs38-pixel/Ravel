# Architecture and trust

Ravel separates three questions that are easy to conflate: **which bytes
exist, which state is published, and which results are authorized**.
Immutable native objects answer the first question. Repository and
Project refs answer the second. Exact execution evidence and policy answer
the third. A local supervisor then reports what it has actually made
available. Advancing one boundary does not automatically advance the next.

## How the subsystems fit together

```mermaid
flowchart TD
    subgraph Repo["Independent repository"]
        W["Working files and index"] --> C["Commit and Tree"]
        C -.-> P["Native object pool"]
    end
    C --> S["Project Snapshot"]
    M["Project Manifest"] --> S
    S --> R["Pinned Runtime Run"]
    R --> A["Verified artifacts"]
    A --> L["Local rollout and serving"]
```

Each repository has its own working directory, index, history, mutable
refs, and storage binding. A Project names independently owned repositories
and chooses revisions from them. It does not combine their Commit graphs.
A Runtime runs tasks against one exact source selection, which may be a
repository Commit or a Project Snapshot. The deployment layer consumes a
specific Run and its verified outputs without reading the originating
working directories as live inputs.

| Record | What it binds | What it does not authorize |
| --- | --- | --- |
| Native Blob or Tree | Canonical content, or a directory's modes and children | A branch update |
| Commit | Exact root Tree, ordered parents, and Commit metadata | The current contents of a working directory |
| Project Manifest | Component identities, mount locations, and dependency edges | The revisions in a particular build |
| Project Snapshot | A Manifest and each component's repository, Commit, Tree, and mount | Source authority for another Project |
| Run and output artifact | A particular execution record and immutable output content | A protected update without the matching qualifying relationship |
| Release and rollout generation | Service configuration, validation evidence, and selected outputs | Database or application-data rollback |

A Snapshot's effective content also has an identity. Histories can
converge to the same composition without becoming the same Snapshot.
Comparing effective content is useful for review; provenance records the
original Snapshot and its lineage, not just an equivalent final directory.

## Repository and storage architecture

```mermaid
flowchart TD
    N["Native reference"] --> C["Commit"]
    C --> T["Root Tree"]
    C --> H["Ordered parent Commits"]
    T --> B["Child Trees and Blobs"]
    C -.-> P["Physical pool lookup"]
    T -.-> P
    B -.-> P
    P --> L["Loose records"]
    P --> K["Immutable packs and indexes"]
```

The native record encodings define object identity independently of a
storage placement. A Blob is file content. A Tree binds path segments,
entry modes, and references to children. A Commit binds its root Tree,
ordered parents, and author and committer metadata. Annotated tags are
objects; a mutable tag name and the object it selects are distinct.
A pack index is a way to find a record, not a new definition of its ID.

Loose records are convenient for direct publication. Packs reduce file
count and let verified exchange reuse grouped data. A shared pool can be
bound to multiple repositories without transferring ownership of their
refs or staged content. The repository still owns its own mutable
metadata. Reachability for storage maintenance therefore includes the
relevant retained roots of **every enrolled owner**, not only the current
branch. A pack inventory or a successful narrow read is not enough to
justify deleting an object. See [Storage and retention](storage.md).

Verification has explicit scope. A quick check inspects structure and
object envelopes; a deep check reads and verifies complete typed content.
Selected path recovery checks the pinned Commit, the necessary Tree
path, and the selected bodies without assuming that omitted data is
available or valid. Neither scope is silently substituted for the other.
With a known exact Git source, the [Git bridge](../guides/git.md) checks
its identities separately from Ravel's. Preserved Git signature bytes
and native validity do not establish trust in a signing key.

| Representation | Primary use | Boundary |
| --- | --- | --- |
| Local loose or packed pool | Read and edit native repository state | Refs and intents are outside immutable paths and packs. |
| Project archive | Transfer portable published refs and exact component closure | Local bindings, working edits, and live Runtime state are not exported. |
| Selective local or remote projection | Recover only the requested files or components | Unrequested data may not be read or proven. |
| Artifact pin or release backup | Recover immutable output, or output plus exact historical source | Restored output alone is not a fresh qualifying Run. |

The normal receiver verifies typed archive data against expected
identities before making a fresh destination visible. A repository
cannot adopt an arbitrary directory just because its path matches the
old local binding. Binding is an identity check; layout and transport
are performance choices. [Remote exchange](../guides/remotes.md) and
[Backup and recovery](../guides/recovery.md) describe the differences
between direct local copy, immutable transfer, and full restore.

### Logical identity, physical placement, and format compatibility

Repository metadata lives in `.ravel/state.sqlite`. Branches, tags,
the index, and worktree intents are transaction records here, not
changes to an existing Commit. A content pool may be shared, but
each repository has its own database and identity. An operation that
relocates shared records must prove that every retained root remains
readable, including staged objects that have no Commit yet.

An immutable pack groups records for lower filesystem overhead.
Its index associates IDs with record locations; the reader must
still enforce the record kind, length, and integrity checks. An
archive can also use family framing to compress related versions.
Family and ordinary encodings decode to the same logical objects.
A smaller archive can make a full transfer cheaper and a narrow read
more expensive, because an individual historical file may share a
frame with other versions. See the [measured tradeoffs](research.md)
before treating one encoding as the best across workloads.

Repository schema and archive layout are separate compatibility
boundaries. For example, storing symbolic links in the staging index
requires a new repository schema because older readers mistake those
rows for ordinary file state. Choosing a different qualified archive
format does not change the history represented in it. When migrating
between versions, keep both an independently checked backup and
software that can read its format.

## Project state and transaction boundaries

A Manifest describes the topology: stable component identities, mounted
path names, and dependency relationships. A Snapshot binds that topology
and the exact Commit and Tree of every selected component, plus ordered
Snapshot ancestry. Workspaces reference immutable Snapshots and may add
their own local checkout state. A dirty Workspace is not a new published
composition.

```mermaid
flowchart TD
    A["Published Snapshot"] --> B["Prepare intended pins"]
    B --> C["Durable proposal or intent"]
    C --> D["Verify pins and applicable policy"]
    D --> E["Recheck expected ref"]
    E --> F["Publish new Snapshot ref"]
    C --> H["Resume or abandon intent"]
    E --> S["Ref changed: refuse stale intent"]
```

Project publication rechecks the expected destination and the relevant
policy instead of assuming that preparation reserved the ref. A protected
Project also needs fresh qualifying evidence attached to the **exact**
prepared candidate. Pending Changes and proposals can be reviewed,
compared, replayed, or tested without advancing published refs. Likewise,
rewinding a Project composition does not rewind its component branches.
The [Projects guide](../guides/projects.md) and [Changes guide](../guides/changes.md)
walk through those operations.

Ravel does not pretend that filesystem replacement and a SQLite update
are one general cross-system transaction. It uses different boundaries
for different operations:

| Operation | What becomes visible | Interruption and recovery |
| --- | --- | --- |
| Object publication | An exact immutable body or record | An unreferenced valid body does not move a ref. It can be checked and reused. |
| Local ref or Project Snapshot publication | The expected ref advances to one checked identity | A stale expectation refuses publication. A durable intent can be resumed through its operation-specific checks. |
| In-place worktree transition | Journaling coordinates edits with repository metadata | Recovery checks what was already applied and preserves unresolved state rather than adopting arbitrary dirty files. |
| Fresh backup restore or receiver | A prepared, independently verified destination | Staging remains private until the required checks finish and a no-replace publication succeeds. |
| Deployment activation | The serving selection changes after validation | A failed activation does not authorize discarding the last healthy serving generation. |

### Why interruption recovery depends on the operation

An ordinary switch checks the two full immutable Tree inventories.
A shared Tree is decoded once at the same path, and normal planning
retains only changed file rows. This is stricter than a read-only
pruned diff: a missing unchanged Tree still prevents a worktree
transaction from starting. Aliased names and boundary cases keep the
established complete planner. The
[paired checkout measurements](../internal/development/planning/research/vcs/CHECKOUT_PROJECTION.md)
separate immutable planning work from complete switches.

A journaled checkout records the planned old and new file identities
and the expected repository state before applying changes. A later
metadata transaction rechecks the plan, then records either the new
active branch, an advanced branch tip, or staged removals, depending
on the operation. Cleanup can remain pending after this transaction.
A recovery tool has to distinguish an unfinished application from a
committed application with cleanup left over. A new file that no
longer matches either checked state is a conflict, not scratch data
that Ravel may delete.

The checkout journal makes that boundary explicit. The ref does not move
when only the working files have been installed, and cleanup never has
authority to publish a new ref.

```mermaid
stateDiagram-v2
    [*] --> Prepared: exact tips and index recorded
    Prepared --> Applying: durable private staging
    Applying --> Applying: resume from checked file identities
    Applying --> Published: installed endpoints verified and ref committed
    Published --> Cleaned: private backups removed
    Prepared --> Abandoned: no file changes began
    Cleaned --> [*]
    Abandoned --> [*]
```

A fresh restore does not need to reconcile other working files.
It builds and verifies a private destination, then attempts an
atomic no-replace publication. A concurrently created destination
wins that race; it is not merged into or overwritten. Remote
publication has a third boundary: prepared immutable parts may exist
before the ref movement. The exact current remote ref has to match
the caller's expectation before a qualified provider can advance it.
A read-only mirror that can return those parts is not evidence that
it implements the conditional writes needed to publish a ref.

An error from one of these operations does not mean every intermediate
immutable write was undone. It means the promised mutable publication
did not succeed unless its exact state says otherwise. Inspect the
recorded receipt, current ref, and journal or staging state before
retrying. Deleting a workspace or an archive is not a recovery step.

## Execution, artifacts, and serving

```mermaid
flowchart TD
    S["Pinned source"] --> B["Build task"]
    B --> T["Test task"]
    B --> A["Verified output"]
    T --> Q["Qualifying Run"]
    A --> G["Release plan"]
    Q --> G
    G --> D["Desired generation"]
    D --> V["Checked activation"]
    V --> O["Observed serving"]
```

The task graph determines which jobs may run in parallel and which
outputs are available to a dependent job. The Runtime records its source
identity, configuration, provider, attempts, and adopted artifacts. It can
reuse verified output under an appropriate action key. A cache match
does not reproduce fresh protected evidence, and copying an artifact into
another Runtime does not copy attestation or publication authority.
[CI and scheduling](../guides/ci.md) and [Artifact handling](../guides/artifacts.md)
explain the exact distinctions.

A release binds the selected source and qualifying Run to an explicit
service specification and its artifact identities. A rollout selects a
desired generation; the supervisor activates a checked generation
separately. This is why status can legitimately report different desired
and serving generations. A warm cache or a recorded listener is not a health check. An observed
local response and a recorded generation together answer a more useful
operational question than a successful build alone. See [Deployment and rollback](../guides/deployment.md).

| Execution profile | What to trust and check |
| --- | --- |
| Trusted host | Tasks have the explicit host authority you grant. Native Windows behavior depends on the executable's compiled support and the tested process ownership model. |
| OCI | Pin the image and trust the local container daemon. Exact source views, read-only policy, limits, and output adoption are separate from image trust. |
| Restricted static Linux | Requires the supported, enforcing host kernel configuration. Unsupported hosts refuse the profile instead of silently using an unconfined task. |
| Local hosting | Listeners are loopback services, not public ingress. Check the configured bound address, release identity, and health separately. |

For an isolated deterministic host task, the reuse key covers the
declared source identity, task definition, verified dependency output
IDs and mounts, and the provider or execution policy. It also incorporates
such host facts as executable identity, operating system, architecture,
and user scope. The key is not a record of every ambient file on the
machine. If a task depends on undeclared mutable inputs, a successful
result from one environment does not establish reproducibility elsewhere.

The release archive preserves a separate relationship between a historical
build, its exact source, and expected artifact manifests. A complete
verification reads the original output bodies. An explicit source-only
comparison can instead check a fresh output against the pinned manifests;
it neither proves the original bodies are present nor recreates the
original Run's authority. See [historical release recovery](../guides/recovery.md).

Signatures prove a relationship only under explicitly trusted keys and
the format's exact signed message. Key custody, the local user account,
the operating system and any selected execution provider are part of
the threat model. The shipped feature matrix is not evidence that
every possible environment has been qualified. See [Provenance](provenance.md)
and [Platform support](platforms.md) for verification scope.

Follow the [integrated tutorial](../guides/tutorial.md) to exercise each
boundary, or read the [contributor guide](../../CONTRIBUTING.md) for the
source layout and qualification commands.

The [original architecture decisions](../internal/development/planning/decisions/ARCHITECTURE.md) and
[signature verification record](../internal/development/planning/subsystems/exchange/SIGNATURES.md)
preserve the detailed invariants and exact qualification evidence.
