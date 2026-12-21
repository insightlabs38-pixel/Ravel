# Projects, Snapshots, and independent Workspaces

A Project is a versioned composition of independently owned repositories.
Use it when the combination of revisions matters, for example when a
codec and an application must pass the same integration tests. Each
repository keeps its own commits, branches, index, and storage binding.
The Project has its own named refs over immutable Snapshots;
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
for changed mounted files. Use names-only review when you need the
changed paths but not text statistics or payload verification:

```sh
ravel project snapshot diff OLD_SNAPSHOT NEW_SNAPSHOT --name-only --path app/src
```

The optional path is literal and rooted at the Project mount layout, not
at the process's working directory. You can repeat it for a small
selection, or pass `--paths-from FILE` with one UTF-8 path per line
(or `--paths-from -` to read standard input). The same manifest
format works for standalone `ravel diff --name-only`.
`--paths-byte-budget` defaults to one MiB of manifest text.
Ravel verifies visited immutable metadata but does not open Blob bodies,
validate omitted owners, or infer a rename from a pair of changed names.
`project snapshot history-page` returns an exact continuation that can
be used even if the named ref later moves.
The scan budget limits how much ancestry is traversed on a page, while
the row limit caps matching results. Pass an exact retained ID for a
repeatable query. `project snapshot evidence` shows the locally recorded
Runs, outputs, and releases related to the selected Snapshot.

Use the same literal mounted-path manifest to find the Snapshots that
changed any of those paths:

```sh
ravel project snapshot history-page main --paths-from review-paths.txt \
  --scan 256 --limit 20
```

An exact directory path includes changes to the Tree below it. A file
path compares the exact immutable entry, including its mode. Each page
returns a canonical scope ID and, if there is more ancestry, the exact
next Snapshot to use with the same manifest. A page can have no matches
and still return a continuation. The query does not read file bodies or
open owners outside the selected mounts. The
[Ravel and QOI example](../internal/development/planning/research/project/WIDE_PROJECT_HISTORY_MANIFEST_RAVEL_QOI.json)
followed exact continuation IDs across 2,200 selected paths and skipped
a Snapshot that changed only an omitted path.

To review two named Workspace pins instead of resolving Snapshot refs
yourself, use the same scope with `workspace compare`:

```sh
ravel project workspace compare baseline review --name-only --paths-from review-paths.txt
```

The comparison reads both workspace names in one Project transaction.
Its pin and manifest summary still describes the full composed change.
The path list follows both historical mount layouts and reads no file
bodies. Unselected owners need not be online. Use `--layout-only` to skip
all component storage, or omit `--name-only` for file-level statistics
and optionally `--patch` for text changes. Uncommitted checkout edits
never enter any of these comparisons. The [real Ravel and QOI holdout](../internal/development/planning/research/project/WIDE_WORKSPACE_COMPARE_RAVEL_QOI.json)
compared 2,200 literal scopes across both layouts and repeated a
selected comparison with the other changed owner offline.

Fetched tracking refs live separately from published refs. An explicit
fetch does not repin active workspaces or authorize a local ref update.
For diverged work, use `project snapshot plan-tracking` to inspect a
three-way reconciliation before `prepare-tracking`, which asserts both
the expected published Snapshot and expected incoming Snapshot. It can
retain independent local changes, but reports overlapping component
changes rather than treating the newest transfer as authoritative.
`prepare-revert` can propose a new descendant with an ancestor's pins,
without deleting the intervening audit history. To revert only an
application while retaining a newer library and the current layout:

```sh
ravel project snapshot prepare-revert OLD_SNAPSHOT --expect CURRENT_SNAPSHOT \
  --component app
```

Select each component by name or ID in the current manifest. Add
`--include-dependencies` only when you intend to restore its dependency
pins too. Ravel checks that each selected component still belongs to the
same repository. It preserves omitted pins and never moves an owner's
branch or edits its working files. A protected Project still requires
a fresh successful Run for the exact proposed Snapshot before it can
publish. Without a component selection, preparation restores all pins
and still requires the same composition.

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

Use `--select` for a short list of mounted paths. To export thousands
of independently chosen files without putting them on the command line,
pass a UTF-8 file with one literal mounted path per line:

```sh
printf 'apps/app/README.md\ndeps/codec/qoi.h\n' > selected.txt
ravel --at review project workspace materialize inspection \
  --paths-from "$PWD/selected.txt" --into "$PWD/selected"
```

Ravel accepts LF and CRLF and rejects duplicate or missing paths. The
list's byte allowance defaults to 1 MiB and can be raised with
`--paths-byte-budget`. The receipt binds the frozen Snapshot, file count,
and canonical selection digest without echoing every path. This is an
exact export, not a writable sparse checkout. Omitted owners can stay
offline; each selected file still has to pass ordinary path and object
validation before the output directory is published. The
[3,072-file Ravel and QOI holdout](../internal/development/planning/research/project/WORKSPACE_BULK_PATH_MANIFEST_RAVEL_QOI.json)
checks the result independently and covers an unavailable third owner.

A scoped local export normally refuses symbolic links. Add
`--safe-links` when the host permits links and the selection includes
their targets in the same owner:

```sh
ravel --at review project workspace materialize inspection \
  --select apps/app/config-link --select apps/app/config --safe-links \
  --into "$PWD/selected-with-link"
```

For a directory link, select the full target directory or a containing
scope, not just individual descendants. The same rule applies to
`--paths-from`. The link text comes from the pinned Snapshot, not the
working copy, and no partial composition is published if a selected
target is missing. The option does not change remote projections or
grant permission to write through a link. The [ripgrep workspace holdout](../internal/development/planning/research/project/WORKSPACE_SCOPED_LINKS_RIPGREP.json)
recovered a real directory link and matched Git's bytes with the other owner offline.

A writable workspace instead provisions independent component repositories
from the Snapshot. Each checkout is named separately under the selected
destination, which differs from the composed mount layout. On hosts
with native link permission, each new member can retain checked file and
directory links confined to its own pinned tree. The [ripgrep writable holdout](../internal/development/planning/research/project/WORKSPACE_WRITABLE_LINKS_RIPGREP.json)
qualified a real directory link and a new independent Commit without
changing either the owner branch or the published Snapshot.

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

Use `project workspace status NAME` to compare an available checkout
head with its frozen Snapshot pin. The report distinguishes an exact
match, a head ahead of the pin, a head behind it, and histories with
neither tip in the other's ancestry. It does not infer the direction
for an unprovisioned component or an unreadable history. Dirty path
status remains separate from the direction of committed history.

To inspect only the work staged or edited under particular mounts, pass
literal mounted paths rather than querying every component:

```sh
ravel --at review project workspace status edit-app \
  --path apps/app/src --path apps/app/tests
ravel --at review project workspace status edit-app --paths-from review-paths.txt
```

A prefix can select a whole mount or a subtree. The byte-bounded manifest
accepts one UTF-8 path per line and can also read standard input with
`--paths-from -`. The result reports local staged and working state only
within those scopes. It uses the independent checkout when one is
registered, keeps omitted writable components pinned-only, and does not
open unrelated owners. A selected owner that cannot be inspected is
reported as unavailable, not clean. The [Ravel and QOI holdout](../internal/development/planning/research/project/WIDE_WORKSPACE_SCOPED_STATUS_RAVEL_QOI.json)
matched standalone status across 2,200 scoped prefixes while the other
modified component was offline.

### Carry committed workspace edits onto a newer Project Snapshot

To see the exact pins before creating an intent, add `--plan` to the
same proposal command. The plan distinguishes local heads to carry,
upstream-only changes, already-published heads, competing heads, and
components deliberately excluded from your selection. It reports
committed checkout identities, not dirty or staged changes. It does
not copy local Commits to their owners, verify every source body, or
grant publication authority. Add `--paths` to list exact mounted paths
changed by each inspected checkout relative to that checkout's pinned
base. Paths come from committed Tree metadata, not working files, and
the list does not verify file contents. Run ordinary proposal
preparation and its policy checks after reviewing the plan.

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
the ordinary command refuses before preparing anything and reports
both inputs. Owners omitted from the workspace are retained at the
target Snapshot's pins.

When a writable workspace contains several unrelated edits, repeat
`--component NAME_OR_UUID` to carry only the commits you intend to
propose. The other components keep their exact pins from the target
Snapshot, even if their working checkouts have different commits or
are temporarily offline. Their registered Project owners must remain
available to verify and retain those pins.

```sh
ravel --at review project workspace propose edit-app --ref main \
  --expect NEW_SNAPSHOT --reconcile-from ORIGINAL_WORKSPACE_SNAPSHOT \
  --component app
```

Dependencies are not pulled into this selection automatically. Add
`--include-dependencies` when their committed checkout heads are
part of the change. The proposal then includes the declared dependency
closure, requires its writable checkouts, and still refuses conflicting
selected edits by default. Omitting a conflicting component is an
explicit scope choice that retains the published version.

If you want to merge two diverged histories for the same selected
owner, use `--merge-components` with the older Workspace Snapshot and
your merge author identity:

```sh
ravel --at review project workspace propose edit-app --ref main \
  --expect NEW_SNAPSHOT --reconcile-from ORIGINAL_WORKSPACE_SNAPSHOT \
  --component app --merge-components \
  --author-name "Reviewer" --author-email "reviewer@example.test"
```

Ravel verifies the exact native histories and uses their actual merge
bases. A new merge Commit has the published tip as its first parent
and the Workspace tip as its second. Neither repository branch is
moved. If the selected heads cannot merge cleanly, Ravel reports the
component and first conflicting path, and creates no Snapshot intent.
A failed preparation can leave verified, unreferenced objects in an
owner pool; it leaves both worktrees and published refs untouched.

The result is still only an exact proposal. It records source workspace
and old Snapshot provenance, does not advance either checkout or the
Project ref, and leaves dirty working files alone. Use the normal
qualification and publication workflow on the exact reconciled
candidate. A [Ravel and QOI rehearsal](../internal/development/planning/research/vcs/WORKSPACE_RECONCILE_RAVEL_QOI.json)
recovered both intended committed edits and excluded uncommitted
bytes while preserving the original checkout.
