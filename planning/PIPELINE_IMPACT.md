# Read-only pipeline impact

Use `ravel pipeline impact pipeline.toml --baseline EXACT_COMMIT` (optionally `--from EXACT_TARGET`). For a Project, use `--snapshot EXACT_TARGET --component PIPELINE_COMPONENT --baseline EXACT_SNAPSHOT`.

A task's optional `inputs` lists portable source-relative paths or directory prefixes. In Projects those paths start at the composed root, including component mounts. Omitted or empty declarations always select the task. Graph propagation selects dependents of impacted tasks, then adds only prerequisites actually needed by selected tasks. Output explains the exact target and baseline, changed regions, and decisions. Removed or newly added directory regions conservatively match declared descendants. Path comparison uses portable folding.

Unavailable ancestry or path data, incompatible Project composition, changed pipeline bytes, or an oversized diff select the full workflow. The command does not run anything. Existing `pipeline run` still executes the full graph and remains the source of guarded Snapshot evidence. Input declarations are not a sandbox or a cache key.
