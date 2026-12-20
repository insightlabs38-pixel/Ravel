# Project CI regression bisect

```sh
ravel --json project bisect --good EARLY_SNAPSHOT --bad LATE_SNAPSHOT \
  --task test --run KNOWN_PASS --run KNOWN_FAILURE
```

Use published Snapshot IDs and real, explicitly selected Run receipts. All receipts must identify exact source on the selected ancestry and share one pinned pipeline/configuration fingerprint. A full successful Run with a successful selected task is a pass. A full Run where that task explicitly returned nonzero is a failure. Focused, skipped, cancelled, infrastructure-failed and otherwise ambiguous results are inconclusive. Docker failure evidence is accepted only when the runner confirmed a normal exit in the exact stopped container before cleanup. Reserved Docker statuses, OOM/runtime errors, failed inspection, and legacy unverified Docker failures are inconclusive; successful full Docker Runs can provide passing evidence. The provider is part of the exact pipeline contract.

If the supplied endpoints establish a bracket, test the returned exact `next` Snapshot with the same pipeline and add the new Run ID. Conflicting observations on the same Snapshot are reported as flaky, and failures preceding later passes are reported as non-monotone. The tool does not run code by itself or collapse equivalent-content history. An adjacent observed pass/fail pair reports components whose immutable pins changed. That is a boundary in the submitted evidence, not proof of the first-ever failure or a claim that one component caused it. Project manifest-only changes may leave the pin-change list empty.

## Authored and explicitly authorized probes

```sh
ravel --json project bisect --good EARLY_SNAPSHOT --bad LATE_SNAPSHOT \
  --task test --run KNOWN_PASS --run KNOWN_FAILURE \
  --probe trusted-host --component app --pipeline ci.toml --probe-budget 4
```

On Unix, `--probe` uses private, exact published inputs and the existing full
Run runner. Specify `trusted-host` **only** for trusted code, or use `docker`
for existing digest-pinned Docker evidence. The probe provider, normalized
pipeline and committed config bytes must match the input Runs. It will not
substitute a current workspace or changed pipeline and never uses cached or
focused evidence to label a probe. No Project or component ref moves.

The modest budget caps **additional** Runs. Save the returned Run IDs and
pass them as `--run` on a later invocation to resume; there is no new mutable
bisect session. A changed pipeline, missing definition, exhausted budget,
or one remaining interval of only inconclusive observations is reported
without silently falling back or rerunning that interval.

### Frozen published endpoints

Named Project endpoints and verified first-parent ancestry are captured in one
catalog read. A budgeted search holds that exact window even if a named ref
advances while a probe executes. A fresh invocation reads the new refs. Each
step still reads and checks the exact Run receipts, provider, pipeline and
configuration, and executes only the exact candidate's privately materialized
inputs. This does not freeze or advance any live ref.

Eight alternating optimized full-CLI pairs across 320 published Snapshots
and two independently pinned repositories located the same adjacent boundary
with eight actual fresh Runs per invocation. Median wall **203→163 ms** and
process CPU **133→97 ms** improved in seven of eight pairs. The eight-Snapshot
control ran three probes; timings were mixed and effectively flat at the
medians. The fixture uses pinned ripgrep source files and a controlled
regression, not a general CI performance claim. A separate native test
advanced a branch during the first real Run and checked both the frozen and
fresh-view behavior.
[Raw paired evidence](../../research/project/BISECT_FROZEN_RESULTS.csv).
Reproduce with
`python3 scripts/project-bisect-frozen-holdout.py STOCK RAVEL RIPGREP_BARE SCRATCH --rounds 8`.

Stock exact `caa50e3` optimized binary SHA-256
`be5c907e27641e44c2e2c2b5b5af20c113538c72bfa87816d283aceef98bbabe`;
source-stamped candidate SHA-256
`1e0f576eb17b3d2b833d87fa1d742c6eb27b2b140f7cacfcbfdfb69c41dca120`.

## Standalone repositories

```sh
ravel --json pipeline bisect --good EARLY_COMMIT --bad LATE_COMMIT \
  --task test --run KNOWN_PASS --run KNOWN_FAILURE
ravel --json pipeline run pipeline.toml --from NEXT_COMMIT --trusted-host
```

The standalone command reads Run receipts from its own repository, checks the exact Commit and its content independently, then locates an observed pass/fail boundary on the bad Commit's first-parent path. Side parents are not linearized; select a separate bracket on that path to investigate merge inputs. The path is capped at 4,096 commits and each request admits up to 256 explicit Run IDs. This form never executes tasks, switches branches, moves refs, or uses staged/working bytes. Replayed, focused, or incomplete evidence cannot establish a boundary.

On Unix, explicitly authorize bounded standalone probes with the same provider and
tracked pipeline path as the endpoint Runs:

```sh
ravel --json pipeline bisect --good EARLY_COMMIT --bad LATE_COMMIT \
  --task test --run KNOWN_PASS --run KNOWN_FAILURE \
  --probe trusted-host --pipeline ci.toml --probe-budget 4
```

Use `trusted-host` only for trusted code, or use `docker` for pinned OCI evidence.
Both endpoints and the first-parent path are frozen once. Every additional Run
uses privately materialized committed bytes and the same exact configuration,
not just an equivalent parsed task definition. A missing or changed pipeline
stops without executing that point. Additional Run IDs can be passed as
`--run` on a later call; once the observed boundary is adjacent, rerunning the
search with the same evidence starts nothing. Inconclusive candidates are not
automatically repeated. This does not move refs or touch the user's worktree.

The standalone hostile-mode boundary remains explicit: workspace pipelines
refuse worktrees containing an unsupported symlink mode. The real dogfood
kept ripgrep's original symlink in its historical commit and removed it only
from the controlled probe interval. The 315-commit repository located the
injected pass/fail boundary over 25 candidates with five fresh Runs, including
two in the first budget-limited invocation. A final repeated report started
nothing and preserved a dirty local file. Reproduce with
`python3 scripts/repository-bisect-dogfood.py RAVEL RIPGREP_BARE SCRATCH`
using the pinned `compat-holdout` branch.

### Verify only the selected Project bracket

The Project search now verifies each Snapshot from the recorded bad tip
through the exact good bound, including both endpoints. Both named refs
still come from one catalog view. An invalid good bound, missing or
altered intermediate Snapshot, and unrelated ancestry still refuse.
Rows before a verified good bound are outside this search; use Project
doctor for complete ancestry. Run evidence and probes stay exact.

Eight paired optimized trials on ext4 took the final seven of 320
published Snapshots. The exact same two fresh probes reached the same
boundary in every pair. Median wall was 73.01→67.39 ms and CPU
30.19→25.83 ms; both improved in all eight pairs. The eight-Snapshot
control was mixed. In the full 320-Snapshot comparison, median wall
improved but only three of six pairs won, and one candidate was a clear
outlier. This is not a claim about full-history performance.

[Late pairs](../../research/project/BISECT_CLOSED_LATE.csv) and
[full controls](../../research/project/BISECT_CLOSED_FULL.csv).
Use the frozen holdout above with `--late-window 7 --rounds 8`, then
repeat without `--late-window` for the full-history control.
Stock exact `889a041` binary SHA-256
`34a557919d7aa90d3183409c08b12e7bcfebbb17521071cb6e7f68ab8fc3aac6`;
trial `3e0568c712d930ed83150a9980b90c9b0d6f9efb8028c31a46e069d8a6c2f35b`.

### Distinguish layout changes from native pin changes

At an adjacent observed boundary with different manifests, the report
also lists exact before/after manifest IDs and changed Project fields
or component definitions. Added and removed members are identified
separately; a changed mount includes both paths. `changed_components`
continues to represent changes to native repository pins only.
The report uses the verified manifests in the frozen bracket, not
the current unpublished layout. Neither kind of change proves cause.

[Two real full Runs](../../research/project/BISECT_MANIFEST_DOGFOOD.json)
used identical repository pins and pipeline bytes. Moving a dependency
from `support` to `support-v2` caused the exact test failure; the report
named that move even after the live unpublished manifest changed again.
Reproduce with `python3 scripts/project-bisect-manifest-dogfood.py RAVEL SCRATCH --expect-manifest-change`.

## Controlled pin combinations

After finding one exact passing and failing boundary, use
`ravel project bisect-composition --good GOOD --bad BAD --run GOOD_RUN
--run BAD_RUN --task TASK --pipeline pipeline.toml --component APP
--provider trusted-host --into NEW_EXPERIMENT`. Both endpoints must have the
same exact Project manifest and unchanged pinned pipeline configuration.
This is a separate execution command and requires explicit authorization
for the same provider as the anchors. Linux/macOS native execution or
digest-pinned Docker follows the ordinary provider's support boundary.

Selectively substitute the changed component trees while holding everything
else fixed. For 2–64 changed components, the ordered search tries proper
subsets by increasing size up to the explicit fresh-Run budget. It plans only
the prefix that can run, not the full exponential lattice. Every combination
has a domain-separated identity and explicit coverage scope, and its Runs
and artifacts stay in a separate ledger. No result can validate protected
publication. The Project, component refs, staging, and worktrees do not move.
The plan is saved before probing; an interruption can leave the plan and
recorded Runs without a complete report.

The default repeats each tested combination twice; use `--repeats N` to
require more observations. Each replicate consumes one Run from `--budget`.
A budget-limited partial replicate does not qualify a consistent result.
A reported minimal observed failure has repeatable failure and every proper subset was observed
passing; missing, insufficient, and inconsistent results remain distinct.
A failing subset and passing superset is reported as non-monotone, not
simplified into a single culprit. Results apply to the exact pinned inputs
and prescribed task, not every environment or causal explanation.

[Delta debugging](https://www.st.cs.uni-saarland.de/publications/details/zeller-tse-2002/)
motivates controlled tests between passing and failing bounds. Here the test
space is the lattice of native Project component pins, not an assumption
that failures increase monotonically.

Run `bash scripts/project-composition-holdout.sh PATH_TO_RAVEL` with a local C
compiler. Two independent edits, a lower admission limit and higher demand,
pass individually but fail together. A third telemetry edit is independent.
All six proper combinations ran twice, the sole observed minimal failure
was the two interacting pins, and the Project retained its published head
and its two original validation records.

The five-repository qualification runs all 30 proper combinations with
three observations each. It distinguishes two independent minimal
failures and catches a passing superset of one witness. A four-Run control
plans only two combinations and makes no full-coverage claim. An adaptive
control resumes the third observation without rerunning its first.

### Wider adaptive composition search

Add `--adaptive` to prioritize smaller parts of the current failing
composition and their complements, checking each intervention against the
frozen pipeline. Use `--budget` to admit the actual Runs. Adaptive ledgers
record each exact probe before execution.

A **single-removal witness** passes after dropping any one member. An
**observed minimal failure** requires passing evidence for every proper
subset. A bounded search neither infers unseen results nor claims a globally
smallest cause. Repeated disagreement and observed non-monotonicity are
reported separately.

See [Zeller and Hildebrandt's delta debugging work](https://www.st.cs.uni-saarland.de/publications/details/zeller-tse-2002/) for the original partition-and-complement idea; Ravel applies adaptive reduction to exact component compositions.

An eight-repository fixture with independently committed changes found the
two-component failure in 18 selected compositions (36 Runs), without
publishing any synthetic Snapshot or changing a dirty source checkout.

Continue a private adaptive ledger with the same endpoint, anchor, task,
provider, and repetition selections plus `--adaptive --resume --into LEDGER`.
`--budget` is the cumulative budget and can be increased. Ravel checks the
plan independently, takes an exclusive ledger lease, reuses exact recorded
observations, and completes any undersampled probe before planning another.
A resumed report is retained as `REPORT-BUDGET.json` alongside the original;
the experimental evidence never becomes protected validation.

### Standalone Windows probes

Build with `windows-host` to use an explicitly trusted, serial native
Windows pipeline for standalone `pipeline bisect --probe trusted-host`.
The probe uses the same pinned pipeline bytes and a private exact source
checkout; it does not switch the author's branch. Docker and protected
Project probes are not enabled by this path. A Windows helper start or
observation failure is inconclusive, as are older Windows failure receipts
that did not distinguish this from an observed task exit.

### Native Windows Project diagnostics

With `windows-host`, Windows can also run Project history probes and
controlled pin combinations using explicit `trusted-host` authorization.
Anchors must be exact Windows development Runs of the same pinned
pipeline and configuration. Each new historical probe keeps that
development-only scope; composition probes remain isolated in their
independent experiment ledger. Neither is sufficient for protected
publication or release approval. Host start failures, cached results,
older ambiguous failures and incompatible providers do not establish an
observed bad bound. Docker stays outside the Windows probe path.

### Find a distinct failing composition

`project bisect-composition --adaptive --disjoint` searches outside an
observed failing witness after its local refinement. Even if the
remaining components pass together, it can test smaller subsets;
a passing superset does not establish that its subsets pass. This
extends the subset/refinement idea of [Zeller and Hildebrandt](https://www.st.cs.uni-saarland.de/publications/files/zeller-tse-2002.pdf)
with disjoint experiments over exact native Project pins. It is not
an exhaustive search for overlapping causes. The separate provider
ledger retains checked Runs on `--resume` and pins the search policy.

In the [six-repository C control](../../research/project/DISJOINT_COMPOSITION_C_CONTROL.json),
standard adaptive search found one failure pair in eight fresh Runs.
Disjoint search found both pairs in 14 Runs, including one hidden in
a passing complement. A resume kept all six earlier Runs and refused
a different search policy. Published refs and their Runs were unchanged.

### Keep evidence without retaining every experimental checkout

Use `--compact-ledger` to discard a private materialized checkout after a
probe records a conclusive result. The exact plan, Run receipts, captured
logs and declared artifacts stay. It retains inconclusive checkouts for
troubleshooting. This is not a cleanup command for existing Project or
repository worktrees. A resumable compact experiment uses the same flag
on later invocations; changing retention is a different plan.

In the [compiler holdout](../../research/project/COMPACT_COMPOSITION_LEDGER_EXT4.json),
twelve matching probes retained the same six artifact manifests and 48
log streams. With 24 MiB of unchanged assets per checkout, the separate
runtime ledger fell from 302.7 MB to 279 KB allocated while preserving
the same observations and minimal dependency interaction. The source
repositories were not part of the measured reduction. Reproduce with
`bash scripts/project-composition-holdout.sh RAVEL --compare-ledger`.

### Run a wider controlled experiment

The per-experiment fresh Run budget now supports more than 255 Runs.
Defaults are unchanged, and a resumed adaptive ledger reads checked
Run receipts one by one rather than keeping a second complete receipt
inventory. The [nine-repository qualification](../../research/project/WIDER_COMPOSITION_RUNS.json)
ran all 510 proper combinations and found two distinct minimal failures.
In the adaptive control, resuming at 263 retained all 260 earlier Run IDs
and ran exactly three new probes. Neither operation published a Snapshot.

Reproduce the two larger dedicated cases with
`cargo test --locked --test project_bisect_composition -- --ignored exhaustive_experiment_records_every_intervention_across_nine_repositories`
and the same command with `adaptive_resume_preserves_streamed_evidence_across_the_old_run_ceiling`.

`bisect-composition --verdict task` is an advisory mode for diagnosing a
selected task when an unrelated sibling fails. A pass requires one fresh
successful selected attempt with an observed zero exit; replayed, skipped,
ambiguous and interrupted attempts are still not passing evidence. The
mode is pinned in the experiment plan and resume checks. It never counts
as full Run qualification. The default `--verdict run` is unchanged.

`bisect-composition --recommend` prints the exact pins of the passing
experimental composition that retained the most newer components among
the ones actually observed. It uses the selected Run or task verdict and
does not assume failures are monotone. It names the observed content and
Runs, keeps exact Commit pins even when endpoint Trees match, and does not
prepare, approve or publish a Snapshot. The saved ledger and its load
protocol are unchanged.

### Triage an exact release queue

Use `project change-set queue-plan` to pin the ordered selections, then
`queue-triage --expect PLAN --set NAME ... --pipeline PATH --component NAME
--task NAME --trusted-host --evidence NEW_DIR` (or choose `--docker`).
Triage first checks the exact baseline. It then tests order-preserving
subsets without publishing, reordering or automatically preparing any
Change Set. A structural conflict, different pipeline configuration,
remote-provider failure or missing verdict is not a passing group.
`--budget` counts candidate groups, including the baseline and blocked
groups; `--verdict task` explicitly narrows the observation.

The independent ledger records exact snapshots and Run identities.
Reports label observed minimal failures, maximal passing groups and
witnessed non-monotonicity. They do not infer results for untested
subsets. A successful matching Run can feed `queue-preview`; protected
publication still requires its own fresh evidence and an exact
`queue-prepare` decision.

[Delta debugging](https://www.st.cs.uni-saarland.de/publications/details/zeller-tse-2002/)
motivates looking for smaller witnesses. Test-order selection ideas
from [Probabilistic Delta Debugging](https://2021.esec-fse.org/details/fse-2021-papers/94/Probabilistic-Delta-Debugging)
and recent [stochastic delta debugging](https://arxiv.org/abs/2607.25695)
suggest useful follow-up experiments with repeated flaky controls. The
current bounded schedule does not implement those algorithms and does
not extrapolate a single observation to a deterministic failure.

The [QOI C-compiler holdout](../../research/project/QUEUE_TRIAGE_QOI.json)
checked all eight combinations of an application change, a compatible
library change, and an independent tooling change. Each half of the ABI
transition failed alone while the pair passed, and the full three-item
queue passed. No Project Runtime or ref was changed. The native test
also serves the exact passing triage Run's artifact through the normal
queue-preview command without running another build.
