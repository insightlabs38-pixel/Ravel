# Project workspace views

A named Project workspace selects a published Snapshot and coordinates the current, independent working copies of its component repositories. It does not clone a repository, switch its branch, change its index, or give the Project authority over another Project's members. Multiple named views over the same machine binding observe the same physical working copy. For independent writable checkouts instead of named views, use the provisioning workflow below.

Use `project workspace create NAME --from main`, `project workspace open NAME`, and `project workspace status`. A worktree report shows each pinned commit, observed head, staged and working deltas, and missing binding diagnostics. Selecting or closing a view only edits the Project database. `repin` requires the prior exact Snapshot.

Use `project workspace materialize --into NEW_DIRECTORY` for execution inputs independent of dirty component worktrees. The system resolves the exact historical manifest and commits, verifies each repository and closure, and writes component trees at their declared mounts. On Linux, macOS and Windows the exact full, selected or prepared Project tree is copied into private sibling staging and exposed in one no-replace directory move. A normal copy or verification failure removes staging; a process exit before publication can leave private scratch but cannot expose the requested destination. On other hosts the previous incomplete-marker contract remains. An existing destination is never replaced. `project smartlog` links the selected component state, separate Snapshot ancestry, and Change Set receipts without merging repository histories into a synthetic one.

## Independently writable Project workspaces

On Linux, macOS, and Windows for supported regular-file modes, `ravel project workspace provision NAME --from SNAPSHOT --into NEW_DIRECTORY` builds independent native checkouts under the component names. The logical Project mounts stay unchanged; the provisioned locations are returned explicitly and shown by `workspace status NAME`. Each checkout begins at the exact published pin, preserves its repository identity, gets a fresh native pool and local refs, and can be worked in with ordinary Ravel commands. Read-only materialization and the original lightweight workspace views remain available. Writable checkout provisioning currently requires platforms with an exclusive same-filesystem directory rename.

The owner Project reserves the name and destination before copying, prepares and verifies every requested component in private staging, then exposes the whole directory without replacing any existing target. A durable ownership marker lets `project workspace resume-provision NAME` reuse complete components or register the already-exposed root after a process exit. It checks both repository and pool identity and preserves local edits during registration. Unrecognized targets are never adopted. Closing the named workspace unregisters it without deleting its checkout; repinning a writable workspace in place is refused.

Independent app/library tests commit and dirty one provisioned checkout while the other and both authoritative originals stay unchanged. Actual subprocess exits after one component and after root publication recover without recopying the completed component or overwriting an edit. A competing destination retains its own files. These local edits do not implicitly publish a Project Snapshot or move any authoritative native ref.

### Windows directory publication

Windows uses the pinned [atomicwrites no-replace helper](https://docs.rs/atomicwrites/0.4.4/atomicwrites/fn.move_atomic.html), which calls [MoveFileExW](https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-movefileexw) without the replace or cross-volume copy flags. The temporary and final directories share a volume. Portable leaf checks and explicit NUL refusal precede this safe API. The owner and readiness files are synced; the Windows path is not advertised as a separate directory-fsync or power-loss guarantee. The platform suite exercises a competing empty directory created just before the final move, and interrupted full and selected workspaces. A valid unrelated directory is not an invitation to adopt or overwrite it.

### Propose committed workspace changes

`ravel project workspace propose NAME --expect BASE [--ref main]` pins the exact committed active heads of the independent component checkouts. The selected Project ref and manifest must still match the workspace's exact published base. Changed component heads must extend their base commits. Ravel copies and verifies only the needed native objects into their owning repositories; it does not move their ordinary refs or commit working files. Staged and dirty checkout bytes are excluded.

The resulting Snapshot intent records its source workspace and remains only prepared. It can be reviewed and tested through the ordinary proposal pipeline, and a required CI policy still controls publication. Closing the workspace cannot erase the captured source receipt or its prepared pins. Tests cover two independent committed component changes with later dirty/staged edits, manifest changes, unchanged owner refs, reopening the exact intent after closing the workspace, and a real protected CLI refusal in the integrated workflow.

### Select writable components

`project workspace provision NAME --from EXACT_SNAPSHOT --into NEW_ROOT --component NAME_OR_UUID` provisions only the selected independent writable checkouts. Repeat `--component` for more components, or add `--include-dependencies` to include their pinned transitive requirements. Omitting selectors still provisions all components. The selection is part of the durable ownership claim and cannot be widened by retrying an existing name. Recovery reuses only matching staged checkouts. Status marks omitted components as pinned but not checked out; it does not open, scan, or report working changes from the omitted owner.

A workspace proposal uses exact committed heads from selected checkouts, keeps the original pins for omitted components, and still does not move owner refs. The complete Snapshot retains its usual verification and publication requirements. A missing omitted owner does not block provisioning the available selection, but this does not claim a complete Project materialization or permit publication without required data. This is component-level sparse provisioning, not individual path sparsity within a component.

Six alternating ext4 pairs used an exact Ravel application fixture with an unrelated 8,340,501-byte previously built Ravel archive in a sibling repository. Selected provisioning took **46.6 ms versus 108.1 ms** full; allocated files fell from **16,916,480 to 118,784 bytes** (independent CAS plus checkout). Small control: 63.9→42.5 ms and 229,376→118,784 bytes. App content and verification matched; cuts after a staged member and after final root move both resumed the exact scope without overwriting edits. [Raw results](../../research/vcs/WRITABLE_COMPONENT_SELECTION_RESULTS.csv); reproduce with `python3 scripts/writable-components-holdout.py RAVEL EXT4_SCRATCH --asset REAL_LOCAL_ARCHIVE`.

### Relocate an independent workspace

Stop commands using the independent checkout, then run `project workspace
move NAME --into NEW_DIRECTORY`. This moves the entire registered workspace
within one filesystem and keeps its exact workspace ID, Snapshot, selected
members, physical pool identities, committed refs, index and dirty bytes.
Nothing is written to the component owners. The destination must be free;
there is no replace, cross-volume copy, or adoption of an arbitrary
already-moved directory.

The Project records the exact old/new roots and member ownership before
the move. Rerun the same command after an interruption. If the move has
not occurred, `project workspace cancel-move NAME` releases its reservation
without touching either directory. If it has moved, finish registration
rather than cancelling it. Close and proposal commands refuse a pending
move; proposal from the completed new root uses the usual protected
Snapshot workflow. Local process-cut tests cover both sides of the move,
an unrelated late occupant, dirty/staged preservation, and exact retry.

### Inventory large view catalogs

The workspace list resolves names, exact Snapshot IDs and active selection
in one bounded read transaction without opening owners. It still refuses
more than 1,000 entries and reports malformed rows instead of silently
dropping them. The same row decoder serves named and active lookups.

Ten alternating CLI pairs per size used a Project over a 355-commit real
Ravel Git history and a separate library, with two exact historical pins.
All 100 sorted inventories, active selections and IDs matched. The 1,001
entry case refused in both versions. Warm ext4 median wall time was
6.42→4.52 ms for 256 views and 12.75→7.35 ms for 1,000; both won 10/10.
The 8-view control was 3.66→3.62 ms, with mixed individual pairs.
[Raw evidence](../../research/project/WORKSPACE_VIEW_LIST_EXT4.csv).
Reproduce with scripts/project-workspace-list-holdout.py BASE NEW GIT
PIN OPAQUE_FILE SCRATCH.

### Portable edits from one Project Snapshot

```sh
ravel --at project patch project-slice --snapshot EXACT_SNAPSHOT \
  --scope app:examples/static --scope library:include/header.h --into edit-copy
# Edit component UUID directories under edit-copy/, keeping the reported ID.
ravel patch capture-project-slice edit-copy --expect-slice SLICE_ID \
  --compact --into component-patches
```

Each selected component is pinned independently to its exact base. The
capture can run with the source Project and all source repositories gone.
It installs `patches.json` and the changed components' native patches as one
new directory, or installs none. Unchanged components are not emitted.
Deletions need explicit `--include-removals`. The metadata proof retains
ancestor names and IDs, not unselected file contents.

Stage patches independently in a writable Project workspace, then use the
existing proposal workflow. Capture itself cannot move Project refs or bypass
required validation. The [Ravel/QOI holdout](../../research/project/PORTABLE_EDIT_RAVEL_QOI.json)
restored 10,865 objects to a separate recipient, captured both patches with
the original owners and bank offline, matched the edited Git reference
bytes, and prepared an independent workspace proposal without publication.

The capture reports an independent set ID. Before opening a writable workspace,
use `ravel --at recipient patch check-project-set component-patches --expect-set SET_ID --snapshot TARGET_SNAPSHOT`.
This checks every component's exact patch bytes and selected preimages against
its immutable recipient pin, even on a sealed restored Project. It changes no
index, ref, or working file. When staging each component, pass its checked patch
ID with `--expect-patch` and its independent active tip with `--expect`.
Neither verified preflight nor stage authorizes protected publication.

The [same two-owner restore](../../research/project/PINNED_EDIT_PREFLIGHT_RAVEL_QOI.json)
passed offline preflight before the recipient created writable workspaces.
The regression rejects a different valid patch for the same component and
preimages, as well as a changed set manifest.
