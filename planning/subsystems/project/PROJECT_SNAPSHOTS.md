# Project Snapshot publication

An existing Snapshot pins a manifest version and an ordered set of exact component commits. Current repository branches are not read to refresh unchanged components. Pass explicit `--pin COMPONENT=REVISION` to advance a selected component. Portable effective content is derived separately from mount locations, roles, dependencies, configuration references, and immutable trees, not local paths or publication history.

`ravel project snapshot prepare` saves a UUID and exact prior ref/manifest/pins. `snapshot resume UUID` verifies and durably retains each repository commit before a Project SQLite transaction inserts the immutable Snapshot and updates its ref. `snapshot create` performs both steps. `snapshot pending` exposes retryable operations. A missing or mismatched local binding never substitutes another repository or a newer head. Rebinding the exact repository and resuming keeps the original proposal.

The component retention receipts are append-only. Aborting an unpublished proposal retains any pins already written; it does not erase objects or affect repository branches. Repeating a completed operation returns its Snapshot. Actual process exits were tested before pins, after each of two independent pins, before the Project commit, and after it. The contract is recoverable across databases, not distributed ACID.

## Non-destructive Snapshot revert

`ravel project snapshot prepare-revert ANCESTOR --ref main --expect CURRENT_SNAPSHOT` prepares a **new** descendant of the expected current tip with the exact published ancestor's pins. It records the ancestor in the local operation receipt and never edits component branches, indexes, or working files. Both snapshots must use the current exact Project manifest; a stale tip, different composition, or unrelated history refuses before preparation.

Inspect the intent with `project snapshot pending OPERATION`, then complete it with the ordinary `project snapshot resume OPERATION`. A protected Project still needs a fresh full Run of that exact proposal, followed by its normal attestation. The ancestor's earlier successful Run does not qualify even when effective content is identical.

## Independent Snapshot refs

Use `ravel project snapshot refs` to list published pointers and `ravel project snapshot fork REVIEW --from EXISTING` to start a new line at an exact published Snapshot. It does not create another Snapshot, rerun CI, or edit a component. Existing names are never overwritten. A later advance of the fork is an ordinary proposal with independent expected-ref and validation checks.

Before preparing a Change Set, run `ravel project change-set diff NAME` to inspect its frozen per-component changes under the historical Project mount names. Pass `--patch` when line edits are useful. The review binds the exact base Snapshot, selection ID and member revisions, even after a newer draft revision or a current manifest edit. It neither prepares nor publishes, never reads dirty working files, and is not CI evidence. Large/binary text retains the existing native diff limits; combined output fails rather than truncating across components.

The pinned diff planner now joins the two sorted file maps directly, preserving exact output ordering, content/mode checks and ambiguous-rename behavior. In eight interleaved optimized in-memory comparisons over 65,536 paths, identical output took 39.51 → 2.73 ms median with no changes and 49.43 → 8.74 ms with 128 actual content changes. This isolates diff-map comparison and its selected Blob checks, not tree enumeration or full CLI latency. Reproduce with `cargo test --release --locked --lib diff::ordered_diff_tests::ordered_diff_comparison -- --ignored --nocapture`; raw rows: `../../research/vcs/DIFF_SCAN_RESULTS.csv`.
A second interleaved run confirmed the improvement and added a denser holdout: no-change 32.49 → 2.28 ms, 128 changes 35.44 → 4.86 ms, and 4,096 changes 80.57 → 49.82 ms. All 24 exact comparison pairs in that run were faster; file-system reads, text edits, rename classification, and output were still checked.

## Rebase a frozen Change Set onto an advanced Project Snapshot

`project change-set restack-plan SET --onto SNAPSHOT` reviews every selected
member against the exact target pins. The target must descend from the
original Snapshot; changed component pins must also descend from their
recorded native bases. The plan lists exact conflicts with paths relative
to each component and under its Project mount. It opens neither dirty
checkouts nor moving repository refs, and makes no changes.

`project change-set prepare-restack SET --expect SNAPSHOT_ID` requires that
the selected Project ref still points to that exact target. Supply an
explicit `--resolve COMPONENT:PATH=theirs` (or `ours` or `base`) per reported
conflict. `ours` means the target pin, and `theirs` means the source Change
revision. Incomplete or extra choices and replays that would silently drop
a selected Change are refused. After all members validate, candidate commits
are constructed detached. The original source Set and named Changes stay
unchanged. Selected members whose bases did not move reuse their exact
frozen revisions; all nonmembers retain their target pins.

The proposal follows normal Snapshot CI/publish rules; preparation alone
provides no CI evidence and does not move any ref. `project change-set
restack-status OPERATION` reopens its exact original selection, targets,
conflict choices and resulting candidate IDs. A process cut before the
single Project proposal transaction may leave detached native objects, but
does not create a half-composed proposal or publish a member branch. Replay
is bounded and never runs source commands. Current scope is 64 selected
components over a bounded first-parent Project ancestry.

## Rehearse an ordered Change Set queue

`project change-set queue-plan --base EXACT --set APP_EDIT --set LIB_EDIT`
computes exact ordered prefixes of distinct draft or prepared Change Sets
sharing one published base. The queue keeps your order and shows a warning
when a component dependency has another update later in the queue.
Disjoint pins combine; a later descendant can extend an earlier Commit.
Different diverged Commits are not silently merged, even if their trees
happen to be equivalent. A conflict blocks its own and all later prefixes.

Use `--expect PLAN_ID --through N --into NEW_DIR` with the same base and
ordered selections to materialize a passing structural prefix. This is an
independent plain directory, not a prepared proposal, a CI result, or a
publication. No queue operation moves a Project or component ref.

[Zuul project gating](https://zuulci.org/docs/zuul/latest/gating.html) and
[GitHub merge queues](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue)
illustrate why ordered combined candidates matter. Ravel’s native tool
inspects component-pin prefixes and refuses ambiguous history rather than
claiming automated merge authority.

On the supported execution platforms, `project change-set queue-test` accepts
the same base, ordered sets, expected plan ID and prefix, plus an explicitly
trusted provider, pipeline component/path and fresh `--evidence` directory.
It keeps the actual Run and outputs in that independent ledger. For example,
an early application update can fail against the old required library even
though the combined prefix passes. Neither trial is protected qualification,
even when it succeeds, and neither can advance the published target.

After reviewing a plan, `project change-set queue-prepare --base EXACT
--set ... --through N --expect PLAN_ID` can create **one ordinary protected
Snapshot intent** against the exact target ref and manifest. The Project
must already name a required pipeline. `queue-status OP` retains the
ordered selection witnesses with the intent. Run the ordinary exact
proposal CI, attest that fresh Run, then resume the intent explicitly.
Queue trials cannot substitute for fresh validation.

The frozen queue intent, not its individual Change Sets, is the
publication unit. The original Change Set records are left untouched.
Withdrawing a prepared queue means aborting that Snapshot intent; it does
not edit the original selections or publish any prefix automatically.

### Preview a tested queue without rerunning it

Once `queue-test` records a successful trusted trial in a private ledger,
`project change-set queue-preview` can serve an exact task output containing
`index.html`. Pass the same base and ordered Changes, `--through`, and
`--expect PLAN_ID`, along with `--run RUN_ID --task TASK --evidence LEDGER`.
The preview rechecks the frozen prefix and non-authorizing receipt, then reads
verified output into a bounded anonymous spool. It opens only loopback,
does not repeat any task, and creates no published Snapshot or deployment.

Prepared proposals retain their exact component roots, even when a
writable-workspace commit has no native branch or published Snapshot.
Pending rows share the existing pool-checkpoint root inventory, under
a key namespace that cannot satisfy a published UUID receipt. Publication
or abort clears pending rows; an interrupted cleanup retains more, never
less. A previous Ravel binary successfully checkpointed a new pending
proposal, which then resumed from the independently recovered pool.

One-step `snapshot create` now refuses a protected manifest before it
creates an unqualified intent. The explicit prepare, Run, attest and
resume workflow is unchanged.

A Change Set restack plan now reports changes in the transitive requirements
of selected components across both exact manifests. This includes changed
pins, requirements that were added or removed, and selected dependencies
whose replayed Commit has not yet been made. A textually reusable revision
does not waive fresh validation against that composition.
