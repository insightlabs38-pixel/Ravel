# Projects, Snapshots, and independent Workspaces

A Project is a versioned composition of independently owned repositories.
Use it when the combination of revisions matters, for example when a
codec and an application must pass the same integration tests. Each
repository keeps its own commits, branches, index, and storage binding.
The Project thereupon has its own named refs over immutable Snapshots;
making a commit in a component does not publish a new Snapshot.

| Record | What it identifies | What it does not do |
| --- | --- | --- |
| Component | A stable Project-local ID for a repository, its mount, and optional dependency relationships | Merge repositories or adopt a working directory by path alone |
| Binding | The local place to find the expected native repository | Change the portable component identity or select its latest bytes |
| Manifest | A versioned topology of component names, mounts, and requirements | Record the particular component revisions for one build |
| Snapshot | An immutable manifest, ordered ancestry, and exact per-component native Commit and Tree pins | Carry working edits or authorize running a program |
| Snapshot ref | A Project-local name that moves between published Snapshots | Move component branches |
| Workspace | A named view of a Snapshot, optionally associated with independent writable checkouts | Substitute dirty files for committed pins |

Each Snapshot and its effective content have distinct identities. Two
histories can converge to equivalent effective content without sharing
the same Snapshot. Use the Snapshot ID for provenance and replay; use
content comparison to ask whether the mounted result is equivalent.

## Compose two owners

With two initialized repositories named `codec` and `app`, each containing
a commit on `main`, create a Project alongside them:

```sh
mkdir review
ravel --at review project init product
ravel --at review project component add codec --repo "$PWD/codec" --mount deps/codec
ravel --at review project component add app --repo "$PWD/app" --mount apps/app --requires codec
ravel --at review project snapshot create
ravel --at review project show
ravel --at review project doctor main --deep
```

The result contains content under `deps/codec` and `apps/app` when
materialized. The names and mount paths need not match actual local
directories. `--repo` is resolved from the command's calling environment;
an absolute value avoids ambiguity when changing the shell's directory.
The requirement says the app depends on the codec. It is not permission
to run the codec, nor a replacement for task-level dependencies in a
pipeline.

Use `project manifest` to inspect the portable manifest. When changing
several mounts or edges together, export it, edit the strict TOML, and use
`project apply --help` for the expected manifest guard. Changing the live
manifest does not reinterpret an already published Snapshot using new
mounts. When moving or restoring a component, bind the expected native
repository identity, not an unrelated repository that happens to have
the same directory name. `project status` explains missing or mismatched
local bindings without silently downloading replacements.

## Freeze a build input explicitly

An initial Snapshot establishes pins for the current components.
Later creation keeps existing pins frozen by default. To adopt a newer
app revision while retaining the codec pin, use `--pin` for the app and
`--expect` for the published ref being advanced:

```sh
ravel --at review project snapshot prepare --ref main --expect OLD_SNAPSHOT \
  --pin app=commit:APP_COMMIT
ravel --at review project snapshot pending OPERATION
```

Replace the uppercase placeholders with IDs from your own checkout and
proposal receipt. A preparation is not publication. It fixes the intended
inputs while leaving the previous ref visible. No concurrent update to
a component's local branch can substitute a different revision in that
proposal. A stale expected Snapshot requires another examination of the
plan, not removal of the guard.

In a Project with no protection requirement, a reviewed intent can be
completed with `project snapshot resume OPERATION`. On a protected ref,
satisfy the applicable pipeline policy using a fresh Run on the exact
candidate, attach the Run when required, and only then resume. The
[CI manual](ci.md) explains the distinction between a protected
qualification Run, a preview, a cached projection, and a queue rehearsal.
A Run ID from a source branch that merely had the same name is not enough.

To compare two compositions, use `project snapshot compare` for pin,
history, and effective content questions; use `project snapshot diff`
for changed mounted files. `project snapshot history-page` returns an
exact continuation that can be used even if the named ref later moves.
The scan budget limits how much ancestry is traversed on a page, while
the row limit caps matching results. Pass an exact retained ID for a
repeatable query. `project snapshot evidence` shows the locally recorded
Runs, outputs, and releases related to the selected Snapshot.

Fetched tracking refs live separately from published refs. An explicit
fetch does not repin active workspaces or authorize a local ref update.
For diverged work, use `project snapshot plan-tracking` to inspect a
three-way reconciliation before `prepare-tracking`, which asserts both
the expected published Snapshot and expected incoming Snapshot. It can
retain independent local changes, but reports overlapping component
changes rather than treating the newest transfer as authoritative.
`prepare-revert` can propose a new descendant with an ancestor's pins,
without deleting the intervening audit history.

## Choose a workspace mode

A view created with `project workspace create` binds a name to a Snapshot.
It can be compared or repinned without modifying a component's existing
working files. For a fresh read-only review in the version-control sense
of “not a registered checkout,” materialize the named view:

```sh
ravel --at review project workspace create inspection --from SNAPSHOT
ravel --at review project workspace materialize inspection --into "$PWD/exact"
```

The result is a fresh filesystem composition at the manifest's mount
paths, not independently initialized repositories. Editing these files
does not create Project changes. For portable edit exchange without
writable checkouts, use the [exact patch and slice workflows](history.md).

A writable workspace instead provisions independent component repositories
from the Snapshot. Each checkout is named separately under the selected
destination, which differs from the composed mount layout:

```sh
ravel --at review project workspace provision edit-app --from SNAPSHOT \
  --into "$PWD/edit" --component app --include-dependencies
printf 'Edited app locally\n' > edit/app/README.md
ravel --at edit/app add README.md
ravel --at edit/app commit -m "Edit app" --author-name Demo --author-email demo@example.test
ravel --at review project workspace propose edit-app --expect SNAPSHOT
```

Here `edit/app` is an independent checkout and `exact/apps/app` is
the composed export. The proposal captures committed checkout heads,
never uncommitted working bytes. This example stages no data in the
original `app` checkout and does not publish the proposed Snapshot.
Choose `resume-provision` when provisioning was interrupted and
`workspace move` for a managed checkout move. A diagnostic about a
pending move is not permission to bind an unrelated location.

The [executable walkthrough](../../scripts/manual-repository-project.sh)
runs these standalone and two-owner examples in disposable storage and
checks independent file bytes. See [Changes and Change Sets](changes.md)
for preserving draft authorship or rehearsing several coordinated
proposals together.

### Carry committed workspace edits onto a newer Project Snapshot

If a coworker already published an independent component change,
the ordinary workspace proposal refuses a stale base. After reviewing
the new composition, explicitly select both the old workspace Snapshot
and the current published tip:

```sh
ravel --at review project workspace propose edit-app --ref main \
  --expect NEW_SNAPSHOT --reconcile-from ORIGINAL_WORKSPACE_SNAPSHOT
```

The current ref must be an exact verified descendant of the older
workspace's pin under the same Project manifest. The intent carries
committed local edits from the selected writable checkouts and
preserves independent changes already included in the newer Project
tip. If both sources changed the same owner's pin to different commits,
the command refuses before preparing anything and reports both inputs.
Reconcile that component's histories explicitly rather than using this
command to choose a winner. Owners omitted from the workspace are
retained at the target Snapshot's pins.

The result is still only an exact proposal. It records source workspace
and old Snapshot provenance, does not advance either checkout or the
Project ref, and leaves dirty working files alone. Use the normal
qualification and publication workflow on the exact reconciled
candidate. A [Ravel and QOI rehearsal](../internal/development/planning/research/vcs/WORKSPACE_RECONCILE_RAVEL_QOI.json)
recovered both intended committed edits and excluded uncommitted
bytes while preserving the original checkout.
