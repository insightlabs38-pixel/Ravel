# History, merge, and exact replay

Ravel records a commit as a tree and an ordered list of parents. A branch
names a tip; it is not itself the history. A merge preserves both lines of
descent, whereas a cherry-pick or rebase creates new commits that replay
changes in another context. A compensating operation can undo content
without removing the earlier commit. Choose the operation based on
whether you intend to preserve ancestry, move one branch, or only
compare candidate results.

The examples use explicit selectors. Replace `SOURCE_ID` or `BASE_ID`
with a full native ID from your repository. Commands that publish a ref
or materialize working files are distinct from previews.

## Find and compare ancestors

```sh
ravel log --all-parents --from review --limit 30
ravel merge-base main review
ravel diff --from main --to review --name-only
ravel merge review --preview
```

First-parent history follows the branch's primary line, including
merges as individual commits; it does not show every commit from
the merged side. Use `--all-parents` when the question is reachability.
A path-filtered first-parent scan can inspect many commits before
finding a matching revision, so its scan budget and row limit are
separate. The merge-base command can return multiple maximal common
ancestors. Do not arbitrarily treat the first returned ancestor as the
only one in a crisscross history. The merge planner synthesizes
intermediate bases where it can and preserves conflicts rather than
pretending an ambiguous decision is clean.

A preview reports what the engine can combine, what needs operator
input, and the exact inputs it inspected. It does not create a pending
merge or guarantee the same outcome if a ref, index, or working file
changes before publication. Ravel can combine certain disjoint text
edits and retain executable modes; overlapping text, binary changes,
competing shape changes, and ambiguous renames can still require a
decision. Successful auto-merge is not semantic proof that the program
still works.

## Resolve a real merge deliberately

Start a merge on the intended active branch after reviewing status and
its exact target. Record a message and author when creating a merge
commit:

```sh
ravel merge review -m "Merge reviewed changes" \
  --author-name Demo --author-email demo@example.test
```

If Ravel reports a pending merge, use the following commands according
to the files actually listed in its receipt:

```sh
ravel merge --pending
ravel merge --render src/settings.toml
ravel merge --resolve-file src/settings.toml --using ../settings.resolved.toml
ravel merge --ours README.md
ravel merge --continue
```

`--render` prints a text conflict without writing it into the checkout.
`--ours`, `--theirs`, and `--base` choose the identified side for a
specific path, including an absent path when that side removed it.
`--resolve-file` reads a separate ordinary file specified with
`--using`, or takes the anchored working file when no external file is
given. It records the exact resolved bytes; a later edit is not silently
substituted during continuation. Use `--executable` when the resulting
mode matters. By default a supplied resolution containing conflict
markers is rejected; do not override the check except when those lines
are intended file content.

Use `diff-json` and `merge-json-plan` to inspect structural differences in
a committed JSON file. On an exact pending JSON conflict,
`merge --resolve-json PATH` records a clean structural result. If the
intended array is an ordered sequence of uniquely keyed records, specify
the JSON pointer and string key using `--array-pointer` and `--array-key`.
Those options are not a general rule for reconciling arbitrary arrays.
Ravel can reconcile independently anchored additions and removals in
one array. An inserted sequence must still have its exact adjacent base
anchors on the side that inserted it. Competing sequences at one gap,
a new key placed in different gaps, or deleting an independently edited
record still requires human resolution. An exact one-sided order is
retained without guessing when the other side left that array intact. The
[dependency-record holdout](../internal/development/planning/research/vcs/KEYED_MIXED_MEMBERSHIP_CARGO_RAVEL.json)
merged two additions, two deletions, and two independent edits from
Ravel's pinned Cargo dependency records. Both side orders returned the
same result, and resolving the pending merge kept both exact parents.
For a known pipeline definition, `merge --resolve-pipeline PATH` uses the
typed pipeline merge instead of treating task declarations as unrelated
text. Inspect the plan and run the merged pipeline before treating it as
qualified. Independent changes to commands for distinct native host
platforms can merge as whole argument vectors when the shared command,
environment, and other execution fields are unchanged. A conflicting
edit to one platform does not splice argument lists.

For TOML manifests, preview changes to existing keys with
`merge-toml-plan FILE --base BASE --ours OURS --theirs THEIRS`. On a matching pending merge, use
`merge --resolve-toml FILE` to record a clean result. This merges exact
value spans and preserves comments, ordering, and formatting outside
them when one layout is unambiguous. It does not rewrite the whole
manifest into a canonical format.

Ravel can retain additions or removals from one complete, unambiguous
layout while incorporating independent value edits from the other side.
If a removed value was edited independently, or both sides changed
their layouts in different ways, use ordinary resolution. Ordinary
arrays and inline tables are single values. For arrays of tables, the
same rule applies to rows with distinct string `name` values.
Unnamed or duplicate-name rows remain opaque. A single unambiguous
row ordering can be kept; competing orders are not guessed. A
[ripgrep Cargo.toml rehearsal](../internal/development/planning/research/vcs/TOML_SPAN_MERGE_RIPGREP.json)
recovered both values and a moved field's comment after Git's text
merge reported a conflict. Validate the result normally: disjoint
keys can still affect each other at build time. A [separate membership rehearsal](../internal/development/planning/research/vcs/TOML_MEMBERSHIP_RIPGREP.json)
kept a new release-profile key and its comment alongside the other
side's debug setting. Cargo accepted the exact result offline.

A conflict draft can be aborted before file application begins. Once a
checked transition starts, use the documented continuation instead of
expecting abort to reconstruct arbitrary edits. A pending record tells
you which operation owns the worktree. Preserve the index and the
private transition data while diagnosing it.

## Replay without accidentally rewriting the source

Use a plan to check a single replay. When the source has multiple
parents, explicitly choose the intended mainline; otherwise there is
no single parent-relative change to replay.

```sh
ravel cherry-pick-plan commit:SOURCE_ID
ravel cherry-pick commit:SOURCE_ID \
  --committer-name Demo --committer-email demo@example.test
```

A replay happens against the current active tip. It is not an ancestry
merge, even when it produces the same changed lines. A conflict can be
inspected with `cherry-pick --pending`. An exact side choice has the form
`PATH=ours`, `PATH=theirs`, or `PATH=base`, supplied to `--resolve`.
Use the checked `--continue` or `--abort` path for an existing prepared
replay rather than launching a new source operation.

For a sequence, `--base` is the excluded first-parent boundary. The
range must meet the command's linear-history contract; this is not a
general-purpose instruction to rewrite a merge DAG. First rehearse
onto a new inactive branch if you need to preserve both originals:

```sh
ravel replay-stack --base commit:BASE_ID --source review --onto main \
  --into rehearsal --committer-name Demo --committer-email demo@example.test
ravel diff --from main --to rehearsal --stat
```

`ravel rebase --base commit:BASE_ID --onto main` instead updates the
active branch after a successful checked replay. A recorded conflict can
distinguish identical paths at different source commits using
`SOURCE_ID:PATH=ours|theirs|base`. Neither operation rewrites teammates'
working files or grants permission to replace a shared remote tip.

## Preview a dependent backport series

`backport-status --plan` tests missing changes individually against the
same release tip. A dependent change may fail that test because it needs a
change you have not yet picked. Switch to `--series` to see what happens
when each successful change becomes the input to the next:

```sh
ravel backport-status --upstream main --release stable --series
ravel --json project backport-status --upstream main --release stable --series
```

Ravel considers changes reported as missing or partial, orders parents
before descendants, and stops at the first conflict. Changes already
carried by the release and merge commits are excluded. A reverted change
is reported separately rather than reapplied, since the revert may have
been deliberate. The report names the last clean Tree, the exact previewed
prefix, and the first unresolved paths. `--only` filters the classification
rows, not the series. The Project form evaluates each differing component
against its own published release pin; it neither moves those pins nor
combines the results into a new Snapshot.

The series does not write Blobs, Trees, Commits, or refs, resolve a
conflict, search alternate orders, or demonstrate build correctness.
In a [pinned zlib rehearsal](../internal/development/planning/research/vcs/BACKPORT_SERIES_ZLIB_HOLDOUT.json),
the second edit conflicted when tried alone, then applied after the first.
The two-change prefix reproduced the exact Tree from an independently
executed [Git cherry-pick](https://git-scm.com/docs/git-cherry-pick);
both tools stopped at the third change.

## Protect the current tip when reversing work

`ravel op log`, `ravel op show ID`, and `ravel reflog BRANCH` answer
different questions. The operation view records successful local
actions and their inputs; the reflog follows the changes of one ref.
An operation record is not a global collaboration log or an off-machine
backup.

`ravel op undo ID` creates a compensating commit for an eligible operation
at the current active tip. It does not erase the operation, roll back
all side effects, or relocate other branches. `ravel op redo UNDO_ID`
compensates for the specified undo. Both are guarded operations with
their own resume or pre-application abort states. A tracked file
can become a directory again, or a tracked subtree can become a file,
when the recorded before and after trees and the current working
files support the exact reversal. Unrelated changes remain in place;
a local change in the affected subtree can block the reversal. If
the branch has advanced, inspect the current history rather than
assuming an old operation still describes a safe inverse.

## Exchange an exact edit without moving a branch

A native portable patch contains selected path identities and preimage
expectations. It is not a shell script nor a fuzzy instruction to add
“similar” text elsewhere. Use an independently received patch ID and
verify before staging:

```sh
ravel patch create --from main --to review --path src --into ../review.ravelpatch
ravel patch stage ../review.ravelpatch --expect commit:BASE_ID \
  --expect-patch PATCH_ID --check
ravel patch stage ../review.ravelpatch --expect commit:BASE_ID \
  --expect-patch PATCH_ID
ravel diff --staged
```

The receiver must be at the exact intended tip with the expected path
preimages. Staging changes the index, not the working files or a
published Project Snapshot. When only the checked paths are relevant in
a very large tree, `--selected-only` verifies that narrow immutable
scope rather than scanning unrelated trees. The ordinary check remains
the right choice when you'd also like evidence about the ordinary
receiver preflight. If an edit changes file/directory topology, the
sender must select and admit that complete root explicitly. A scoped
patch must not stand in for a complete archive.

### Turn an offline edit set into one Project proposal

A portable Project slice carries selected paths from several component
repositories and enough exact base metadata to capture the edits
offline. After reviewing the returned patch set ID, the recipient can
prepare the changes without staging in either owner checkout:

```sh
ravel --at project patch project-slice --snapshot BASE_SNAPSHOT \
  --scope app:src/main.rs --scope codec:src/lib.rs --into ./authoring
# Edit the captured files inside the component directories under ./authoring.
ravel patch capture-project-slice ./authoring --expect-slice SLICE_ID \
  --compact --into ./handoff
ravel --at project patch prepare-project-set ./handoff \
  --expect-set PATCH_SET_ID --expect BASE_SNAPSHOT -m "Apply the reviewed edit set"
```

For a wide selection, use `--paths-from FILE` instead of individual
`--scope` flags. Supply one Project-mounted file or directory path per
line. Standalone `patch slice` accepts the same manifest format, with
paths relative to its repository rather than a Project. The original
repositories are needed to create the slice; portable capture can work
without them.

To give the editor a precise place to add a file, include its absent path
and pass `--allow-missing` at slice creation. Its parent must be an existing
ordinary directory in the base. The slice proves that the name was absent
and reserves that one file, not a subtree. For example, add
`--scope app:src/new_module.rs --allow-missing` to the command above, then
create `src/new_module.rs` under the app component's `files/` directory.
You can leave a reservation unused. Outside names and case aliases are
not admitted. A new file under an existing selected directory does not
need its own reservation because the directory already sets the scope.
The [two-repository holdout](../internal/development/planning/research/project/OFFLINE_ADDITIONS_RAVEL_QOI.json)
created both additions with the owners offline and qualified the result
against the newer Project.

By default, the current published Snapshot must be the capture base.
If the Project advanced, `prepare-project-set --retarget --expect CURRENT_ID`
can carry the exact changes onto a verified descendant. Ravel checks that
the original components still bind the same repository IDs and that each
touched path still has its original preimage. Unlike a textual merge,
this refuses overlapping changes. It retains unrelated edits, new
components, and the current Manifest and policy. The prepared operation
records the original Snapshot identity. Use the read-only
`check-project-set` to check compatible preimages at another retained
Snapshot without preparing any changes.

Ravel verifies the entire selected patch set before installing component
edits. It prepares new independent child Commits without moving owner
branches, changing their staged files, or writing to their checkouts.
The Project ref stays unchanged until publication. For a protected Project,
run the required pipeline on that exact proposal, then attest and resume it
as shown in the [integrated tutorial](tutorial.md). The
[Ravel and QOI holdout](../internal/development/planning/research/project/PORTABLE_RETARGET_RAVEL_QOI.json)
qualified offline changes while retaining an intervening app Commit and a
newly added support component.

For draft revisions, local reviews, or coordinated multi-repository
changes, use the [Project and Change model](projects.md). For exact
cross-branch content tracing, treat equivalence and replay plans as
advisory evidence, not as authorization or proof of program behavior.

On Linux and macOS, a checked link change can be replayed, undone, and
redone through the exact journal when its destination remains valid in the
resulting tree. This does not follow links when computing the delta or
open a target outside the checkout. The replay still refuses unsupported
file/directory topology changes and does not enable writable links on
Windows. See [Git interoperability](git.md) for the checked export model.
