# Read-only pipeline impact

Use `ravel pipeline impact pipeline.toml --baseline EXACT_COMMIT` (optionally `--from EXACT_TARGET`). For a Project, use `--snapshot EXACT_TARGET --component PIPELINE_COMPONENT --baseline EXACT_SNAPSHOT`.

A task's optional `inputs` lists portable source-relative paths or directory prefixes. In Projects those paths start at the composed root, including component mounts. Omitted or empty declarations always select the task. Graph propagation selects dependents of impacted tasks, then adds only prerequisites actually needed by selected tasks. Output explains the exact target and baseline, changed regions, and decisions. Removed or newly added directory regions conservatively match declared descendants. Path comparison uses portable folding.

Unavailable ancestry or path data, incompatible Project composition, changed pipeline bytes, or an oversized diff select the full workflow. The `impact` command does not run anything. To execute the focused set deliberately, use `pipeline run pipeline.toml --trusted-host --focus-from EXACT_COMMIT`, or replace `--trusted-host` with `--docker` for an OCI pipeline. The Run stores the impact decision and shows skipped attempts on reopen. If no tasks are selected, it does not even materialize source.

Ordinary `pipeline run` without `--focus-from` still requests the full graph. A focused Run cannot attest a protected Snapshot or drive a manual or automatic deployment, even when conservative fallback caused it to execute every task. Its verified artifacts remain available for inspection and export. Input declarations are not a sandbox or a cache key.

An unsuccessful full Run can be retried with the ordinary explicit provider flag and `--retry-of RUN_ID`. Supply the same exact commit or Snapshot, config path, and Project component if applicable. The previous Run and outputs are unchanged. The new Run records its parent ID and executes the full graph in fresh scratch; it does not resume interrupted commands or inherit successful attempts. Changed pins, active or successful Runs, focused receipts, and cache replay are ineligible.
