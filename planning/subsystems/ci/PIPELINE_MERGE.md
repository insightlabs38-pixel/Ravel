# Typed merge plans for native pipeline definitions

`ravel pipeline merge-plan pipeline.toml --base BASE --ours OURS --theirs THEIRS`
compares three exact committed Ravel pipeline files. Existing parsing
normalizes declarations that are already order-insensitive in the pipeline
schema. Independent named-task additions, edits or removals combine, but
different changes to the same task remain a conflict. Argument order is
preserved. The resulting complete definition has to pass the ordinary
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
