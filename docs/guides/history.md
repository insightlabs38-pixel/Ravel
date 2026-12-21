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
For a known pipeline definition, `merge --resolve-pipeline PATH` uses the
typed pipeline merge instead of treating task declarations as unrelated
text. Inspect the plan and run the merged pipeline before treating it as
qualified.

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
their own resume or pre-application abort states. If the branch has
advanced in the meantime, inspect the current history rather than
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
