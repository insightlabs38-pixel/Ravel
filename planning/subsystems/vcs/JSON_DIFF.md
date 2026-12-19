# Exact semantic JSON diff

`ravel --json diff-json config.json --from OLD --to NEW` compares an ordinary committed JSON file at two exact, jointly resolved revisions. It ignores property order and whitespace, reports sorted JSON Pointer edits (including escaped slash and tilde), and preserves ordered arrays by reporting a changed array as one replacement. File mode changes are separate from JSON value changes. It never reads dirty worktree content or modifies the index, pool or refs.

This is an opt-in integer JSON profile, not an automatic replacement for ordinary diff or a merge driver. It accepts exact signed and unsigned integers and refuses decimals, exponents, oversized integers and duplicate keys instead of silently rounding or discarding values. Each source is bounded at 256 KiB; long pointers and excessive edit counts also refuse. Use ordinary text diff for unsupported inputs.

`ravel --json merge-json-plan PATH --base BASE --ours OURS --theirs THEIRS` previews a three-way comparison under the same parser profile. It combines independent edits to existing objects, treats arrays atomically, and reports exact pointers for competing values, add/add and delete/modify conflicts. A conflict with present JSON null is distinct from a missing key. On conflict no partial merged value is returned. The plan is read-only and does not replace ordinary merge, resolve a worktree conflict, publish any objects or apply the prospective JSON.

For an existing merge draft on Unix or Windows, `ravel merge --resolve-json PATH`
opts that exact conflict path into the structured planner. Repeat the option
for up to 16 distinct paths to record a batch. Every plan uses the base and
two tips already pinned by the draft; a missing path, unsupported input, or
competing value rejects the whole batch. Combined pretty-printed output is
bounded at 8 MiB, and if another process changes a selected resolution while
planning, it is not overwritten. All accepted choices enter one transaction;
they do not change working files or refs. The normal `merge --continue`
journal still checks the dirty worktree and applies the full merge. Only
selected JSON paths can be reformatted.
