# Changes, Change Sets, and review

A logical Change keeps a stable identity while its author revises the
work. A Change revision represents one captured selection of files at an
exact base. Revising the Change adds evidence; it does not rewrite the
older revision, update an ordinary branch, or implicitly stage files.
This is useful when the edits worth reviewing are not identical to the
next ordinary commit you want to make.

## Capture and review work before publication

In one component repository, name a Change at the intended base and
edit the files to be reviewed. Then capture the exact paths:

```sh
ravel change create parse-header --description "Validate the header parser" --from main
ravel change revise parse-header --path src/header.rs -m "Check the parsed length" \
  --author-name Demo --author-email demo@example.test
ravel change show parse-header
ravel change log parse-header
```

Use `--remove` for an intended deletion and `--expect` when your revision
depends on the previous captured revision still being the latest.
Working files and the ordinary index remain separate. Capture paths or
removals explicitly; a Change is not a storage location for everything
the filesystem happens to contain.

`change hunks` lists exact selectable text hunks from a frozen revision.
`change split` can derive new Changes from selected paths or supported
hunks, and `change combine` can join frozen Changes at the same exact
base when they reconcile. With `--merge-content`, an edit to a
uniquely identified moved file follows that file. A new ordinary file can
also follow a whole-directory move if every original leaf moved exactly
and kept its relative path. An occupied target is a conflict, not an
instruction to replace a file. This is narrower than similarity-based
rename detection and applies to the detached combination, not replaying
recorded workspace operations.

`change restack` derives a Change on a descendant base instead of
quietly modifying the existing one.
`change source` reports checked derivation evidence. None of these
operations is a general promise that programs with equivalent-looking
edits behave the same.

Compare immutable revisions with `change compare`. Record and inspect
decisions with `change review` and `change reviews`. An approval applies
to the captured revision it identifies; it must not carry over to a
later revision just because the logical Change and its display name
are unchanged.

## Coordinate revisions in a Change Set

A Change Set freezes selected Change revisions against one published
Project Snapshot. The revisions can come from different owners. The
Project keeps the exact mounts and pins needed to review them
together without inventing a single shared history:

```sh
ravel --at review project change-set create parser-rollout \
  --description "Deploy codec and app changes together" --base SNAPSHOT \
  --select codec=parse-header@CODEC_REVISION --select app=accept-header@APP_REVISION
ravel --at review project change-set validate parser-rollout
ravel --at review project change-set diff parser-rollout
ravel --at review project change-set prepare parser-rollout --ref main
```

Specify full Change revision IDs when sharing a reproducible recipe.
Omitting `@FULL_REVISION` asks the creation command to resolve the
named Change's current revision when it freezes the set, not to use
whatever that name points to at publication time. Validation checks
structure and verified objects; it does not run the pipeline. Preparation
checks the candidate against the target ref. In the protected flow,
a fresh qualifying build still has to identify that exact proposal
before `project change-set publish` can authorize the transition.

Use `project change-set impact` to inspect possible task impact
without preparing or running the change. If the base has advanced,
`restack-plan` shows exact conflicts across owners. A successful
`prepare-restack` records a new proposal and its per-component
choices. It does not make an old review or Run a valid approval for
the rewritten candidate.

## Work ahead without making a speculative Run authoritative

Queue commands can fix an ordered list of Change Sets, inspect their
dependencies, and test prefixes of that list. A prefix matters because
a consumer update might only build with a preceding library update.
Use `queue-plan` first, `queue-test` for the exact rehearsal, and
`queue-preview` to inspect verified output of a recorded test without
silently running it again. A preview is a read/review surface, not a
deployment authorization.

A passing queue prefix does not predict every subset or larger prefix.
`queue-triage` reports only the tested outcomes; interaction failures
and non-monotonic outcomes are possible. `queue-prepare` creates an
ordinary candidate for fresh protected qualification. Save the ordered
selections or its receipt when handing an investigation to someone
else, rather than telling them to rerun whatever is currently pending.

For independent offline review, use `export-review` and `read-review`.
`materialize-review` reconstructs the verified proposed files in a
fresh destination. If exchanging several generations, exact
`review-delta` and `expand-review` can reuse unchanged sections; keep
the named base rather than attempting to expand against any convenient
review. A review archive never advances either party's published ref.

## Trace an edit across separately maintained releases

`ravel project trace-change --component NAME --commit ID --from SNAPSHOT`
follows a particular native edit through published Project history.
`ravel project backport-status --release SNAPSHOT --upstream SNAPSHOT`
checks corresponding component histories independently. It can report
exact copies, containment or partial overlap, inverses, and missing
edits. On a nominated candidate, `--plan` provides an in-memory replay
preview without staging files or creating a proposal. Use
`project change-set overlap` to inspect already landed and pending
exact-equivalence evidence before queueing the same work twice.
These tools do not decide which parent is the correct release policy
or which code changes must be deployed.

In a [two-owner rehearsal with zlib-ng](../internal/development/planning/research/vcs/ZLIB_NG_PROJECT_BACKPORT.json),
the independent application was unchanged. The Project and standalone
checks agreed on 67 copied edits, 12 partial matches and 1,088 missing
edits for the selected zlib-ng histories. A nominated absent change
had a clean two-path replay preview with no ref update. Treat the
numbers as a record of that particular range, not a claim about all
upstream changes or their behavior.


The [protected developer-loop rehearsal](../../scripts/real-workflow-dogfood.sh)
combines an imported Git directory link, an in-place merge resolution,
a checked two-owner Project Run, exact protected publication, and a
strict Git reverse export. It runs offline on Linux or macOS in new
temporary directories; it does not modify an existing repository.
