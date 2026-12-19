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
