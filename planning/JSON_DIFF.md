# Exact semantic JSON diff

`ravel --json diff-json config.json --from OLD --to NEW` compares an ordinary committed JSON file at two exact, jointly resolved revisions. It ignores property order and whitespace, reports sorted JSON Pointer edits (including escaped slash and tilde), and preserves ordered arrays by reporting a changed array as one replacement. File mode changes are separate from JSON value changes. It never reads dirty worktree content or modifies the index, pool or refs.

This is an opt-in integer JSON profile, not an automatic replacement for ordinary diff or a merge driver. It accepts exact signed and unsigned integers and refuses decimals, exponents, oversized integers and duplicate keys instead of silently rounding or discarding values. Each source is bounded at 256 KiB; long pointers and excessive edit counts also refuse. Use ordinary text diff for unsupported inputs.
