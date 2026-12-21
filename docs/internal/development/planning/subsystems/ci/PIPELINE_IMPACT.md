# Read-only pipeline impact

Use `ravel pipeline impact pipeline.toml --baseline EXACT_COMMIT` (optionally `--from EXACT_TARGET`). For a Project, use `--snapshot EXACT_TARGET --component PIPELINE_COMPONENT --baseline EXACT_SNAPSHOT`.

A task's optional `inputs` lists portable source-relative paths or directory prefixes. In Projects those paths start at the composed root, including component mounts. Omitted or empty declarations always select the task. Graph propagation selects dependents of impacted tasks, then adds only prerequisites actually needed by selected tasks. Output explains the exact target and baseline, changed regions, and decisions. Removed or newly added directory regions conservatively match declared descendants. Path comparison uses portable folding.

Project impact also follows transitive `requires` edges in the exact pinned manifest. If a required component's source tree changes, tasks with inputs inside its dependent mounts are selected even if those inputs did not themselves change. The report identifies a changed upstream mount and preserves the exact path diff separately. Declared direct path matches take priority. This can only add validation; it is not runtime dependency discovery or a replacement for full publication evidence.

Unavailable ancestry or path data, incompatible Project composition, changed pipeline bytes, or an oversized diff select the full workflow. The `impact` command does not run anything. To execute the focused set deliberately, use `pipeline run pipeline.toml --trusted-host --focus-from EXACT_COMMIT`, or replace `--trusted-host` with `--docker` for an OCI pipeline. The Run stores the impact decision and shows skipped attempts on reopen. If no tasks are selected, it does not even materialize source.

Ordinary `pipeline run` without `--focus-from` still requests the full graph. A focused Run cannot attest a protected Snapshot or drive a manual or automatic deployment, even when conservative fallback caused it to execute every task. Its verified artifacts remain available for inspection and export. Input declarations are not a sandbox or a cache key.

An unsuccessful full Run can be retried with the ordinary explicit provider flag and `--retry-of RUN_ID`. Supply the same exact commit or Snapshot, config path, and Project component if applicable. The previous Run and outputs are unchanged. The new Run records its parent ID and executes the full graph in fresh scratch; it does not resume interrupted commands or inherit successful attempts. Changed pins, active or successful Runs, focused receipts, and cache replay are ineligible.

For a prepared Project proposal, run `ravel --at PROJECT pipeline impact pipeline.toml --proposal OPERATION --component APP`. This uses the proposal's recorded exact parent rather than the current ref and does not accept a separate baseline. The result remains tied to that pair even if the branch advances. An initial proposal has no baseline and selects the full graph; a changed manifest or pipeline still falls back conservatively. Published and aborted operations refuse proposal mode. The command never materializes files, executes tasks, creates a Run, or satisfies protected publication. Use an actual full proposal Run and explicit attestation separately.

For published Project comparisons the ancestry proof runs in one SQLite read transaction, retaining only the most recently verified manifest. Every intervening Snapshot and its exact pins still undergo identity reassembly before its parent is used. A corrupted intermediate pin refuses proof rather than authorizing a narrow decision, and the original 4,096-edge bound is unchanged. In eight warmed ext4 pairs on real published metadata, a fixed-manifest 768-Snapshot proof took 204.90→10.75 ms median; 160 distinct manifests took 43.02→5.28 ms; the two-Snapshot control took 265→229.5 µs. This measures the ancestry proof, not execution or whole impact latency. Raw rows: `../../research/ci/PROJECT_IMPACT_ANCESTRY_RESULTS.csv`; rerun `RAVEL_ANCESTRY_BENCH_DIR=SCRATCH cargo test --release --locked --lib published_ancestry_comparison -- --ignored --nocapture`.

Use `ravel --at PROJECT project change-set impact CHANGE_SET pipeline.toml --component APP` to review a frozen Change Set even **before** preparing a proposal. It assembles the exact candidate from the recorded base pins, selected Change revisions, and historical mount names. It checks selected object closure and predicts the same immutable Snapshot ID that a later preparation must use. Later Change tip updates, dirty files and current manifest edits do not change the review. This is not a claim that a historical candidate can still be published, nor does it execute or attest any task.

### Retained compiler observations

On Unix, add `--observed-from RUN_ID --depfile TASK=OUTPUT` to an ordinary read-only impact comparison. Repeat `--depfile` for additional distinct tasks. The output must be a declared artifact of a freshly executed, successful full Run at the exact baseline and the same pinned pipeline. Ravel reads the selected verified bytes from the local runtime; it does not read the live worktree, re-run the compiler, or allow older cache replay to stand in for the observation.

The supported subset is one primary compiler Make dependency rule with portable relative paths, including continuations and escaped spaces. Reports keep the exact changed paths, task trigger, and original Run/artifact identities separate. Evidence only adds selections. Wrong-baseline, damaged, or unsupported observations fall back to the full graph; ordinary protected validation and execution behavior are unchanged.

In the two-component native C test, the fresh build observed an escaped-space header the app task had not declared. Editing that header selected the compiler, its prerequisite, and downstream review without selecting an unrelated task. Editing only an unused header did not select it. A wrong baseline and damaged dependency output fell back conservatively. This is positive evidence, not a claim that compiler observations are complete. For comparison, see the [Clang dependency-scanning interface](https://clang.llvm.org/docs/StandardCPlusPlusModules.html) and [Cargo's dep-info coverage](https://doc.rust-lang.org/stable/nightly-rustc/cargo/core/compiler/output_depinfo/fn.output_depinfo.html).

The compiler flags `-MMD -MP -MF observed.d -MT output.o` are supported,
including multiple emitted primary targets and an empty phony rule only
for a dependency named in the primary rule. Paths must still be portable
relative paths. A second independent rule, recipe, unrecognized syntax
or unexpected target refuses the observation. See the compiler's
[dependency-generation options](https://gcc.gnu.org/onlinedocs/gcc/Preprocessor-Options.html).

Use the same verified observations for actual focused execution:
`ravel pipeline run pipeline.toml --trusted-host --focus-from EXACT_BASELINE --observed-from BASELINE_RUN --depfile TASK=OUTPUT`.
For a Project, also select the exact target Snapshot and pipeline component.
Run status retains the accepted source Run and artifact IDs alongside reasons.
In an actual C Project fixture, the observed header edit ran the compiler,
its prerequisite and its dependent; the unrelated task was skipped. The
unused-header control ran nothing. The wrong-baseline control executed
the full graph conservatively but still recorded focused coverage. Neither
focused control can be reused as an exact full observation or satisfy
publication/deployment authority.

Six alternating optimized ext4 pairs compiled 12 separate C translation
units with GCC 14.2, each with a downstream artifact check. After editing
one discovered header, full execution ran 24 tasks and took **2.369 s**
median. The observed focused run selected exactly the affected compiler
and check, taking **0.266 s**. It reproduced the same verified artifact in
all six pairs, and the first output was independently materialized.
The selection intentionally has less coverage, not faster full validation.
Reproduce with `python3 scripts/compiler-focus-holdout.py RAVEL EXT4_SCRATCH`.
[Raw rows](../../research/ci/COMPILER_FOCUSED_RESULTS.csv).
Optimized full-feature candidate SHA-256
`522320a5d05602c7421d43a7d53db83c9d41660ad95b1331180317c2b624010e`.
