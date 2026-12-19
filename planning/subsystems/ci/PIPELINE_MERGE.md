# Typed merge plans for native pipeline definitions

`ravel pipeline merge-plan pipeline.toml --base BASE --ours OURS --theirs THEIRS`
compares three exact committed Ravel pipeline files. Existing parsing
normalizes declarations that are already order-insensitive in the pipeline
schema. Independent named-task additions, edits or removals combine, but
different changes to the same task remain a conflict except for the
explicit literal-environment rule below. Argument order is preserved. The resulting complete definition has to pass the ordinary
parser: two independently valid sides can still create a cycle, remove a
required task, introduce a case-alias or choose incompatible execution modes.
Plans that do not validate have diagnostic rows and no candidate.

Use `--json` for the exact input IDs, output pipeline identity, canonical
TOML and structured conflicts. This does not read the working copy or
execute a pipeline. `ravel merge --resolve-pipeline pipeline.toml` explicitly
plans with the three exact inputs recorded in an existing merge draft. A
clean result is stored as a custom resolution and only the usual
`merge --continue` journal may install it. It uses canonical TOML, so
formatting and comments from the originals are not retained. Plain text
merge and manually edited resolutions remain available. This is schema
validation, not proof the separately authored task commands work together.


## Literal environment keys

If all three definitions have the same command, provider, dependencies,
paths, limits and cache controls for a task, combine independent edits to
distinct literal environment keys. An exact one-side removal can combine
with another key's edit, but removal versus edit of the same key, two
different assignments to one key, or an overlapping change to execution
controls still refuses. Case aliases across the three key sets also refuse.
Diagnostics identify the conflicting key, not its
values. The full merged definition must still parse and validate. This
does not infer that the commands interpret unrelated variables independently;
explicitly resolve and test the resulting definition as usual.

The [independent CLI receipt](../../research/ci/PIPELINE_ENV_MERGE.json)
imported parallel Git edits to one literal table, refused conflicting
assignments and an overlapping command edit, and left the exact ref and
file untouched until ordinary merge continuation. The resulting pipeline
ran the C compiler and exported the expected `3:9` artifact. Reproduce with
`python3 scripts/pipeline-env-merge-holdout.py RAVEL SCRATCH` on Linux with
a local C compiler. This is not automatic resolution or a latency claim.
