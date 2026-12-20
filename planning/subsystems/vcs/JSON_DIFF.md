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

### Explicit keyed ordered arrays

Add `--array-pointer '/services' --array-key name` to `merge-json-plan`, or
to `merge --resolve-json service.json` for an exact pending conflict. Only the
selected array gains row-level merge. Its rows must all be objects with unique
nonempty string keys. This can combine changes in separate fields of the
same row or in separate rows. A one-sided insertion may preserve every
base row in its original order while the other side edits existing rows.
Both sides may also agree on exactly the same expanded key sequence, or
insert rows in different gaps between unchanged base keys. Each gap must
have a single exact sequence: differing orders in the same gap and
the same inserted key appearing in two gaps are refused. Different
values in the same new row remain an add/add conflict.

The pointer uses JSON Pointer escapes and traverses only object properties
before reaching the array; an empty pointer selects a root array. If
both sides only retain ordered subsets of the original keys, a deletion
merges when the other side leaves that row unchanged or also deletes it.
An attempted deletion of an edited row reports a delete/modify conflict.
Reordering, mixed insertion and deletion, competing insertion orders,
and malformed or duplicate rows refuse rather than guessing. Ravel does
not sort rows, infer schema or merge nested unselected arrays. Conflicts
inside a validated row report its numeric JSON pointer in the projected
order and suppress the merged value. With no rule, ordinary array
behavior is unchanged. A clean explicitly recorded resolution still
needs `merge --continue` and the usual dirty-file checks.

The optimized holdout used all 35 ordered records in the original
[whisper.cpp CMake presets](https://github.com/ggml-org/whisper.cpp/blob/c331e9ca30b539cb5104150cabd654b6d6cd011c/CMakePresets.json),
with controlled disjoint edits in the same record and a second record.
Baseline reported one atomic array conflict; the keyed plan reproduced
the complete independently constructed result, with its original order.
This tests native text integration, not CMake execution. Reproduce with
`python3 scripts/keyed-json-preset-holdout.py RAVEL EXACT_CMakePresets.json SCRATCH`.
The holdout pins the upstream Git Blob and never alters the donor.

An independent insertion fixture used the same pinned 35-row source.
It combined an explicit new row at position 13 (zero based) with an
independent field edit, produced the same planned bytes with exchanged
sides, and rejected a competing insertion sequence. It then created a
real native merge conflict; recording the rule left files and refs
unchanged until explicit continuation, which installed the exact merged
JSON with the expected ordered parents and passed deep verification.
[Receipt](../../research/vcs/KEYED_JSON_INSERT_WHISPER.json).
Reproduce with `python3 scripts/keyed-json-insert-holdout.py OLD NEW EXACT_CMakePresets.json SCRATCH`.
Add `--disjoint` to check the independent prefix and gap-13 insertions
against the older single-gap behavior. The real fixture preserved both
additions and every existing row, matched after swapping the merge sides,
and still refused two competing sequences in one gap.
[Disjoint-gap receipt](../../research/vcs/KEYED_JSON_DISJOINT_GAPS_WHISPER.json).

The existing-order path also matched 192 CLI outputs on the pinned 35-row
preset and a separate 4,096-row fixture. On the latter, keyed-plan median
CPU was 21.98 → 21.76 ms and, with order reversed, 26.08 → 25.62 ms.
The ordinary atomic-array control changed direction between acquisitions,
so it does not establish a speed claim or a regression. [First](../../research/vcs/KEYED_JSON_EXISTING_ORDER.csv)
and [reversed](../../research/vcs/KEYED_JSON_EXISTING_ORDER_REPEAT.csv)
receipts; reproduce with
`python3 scripts/keyed-json-stable-order-holdout.py OLD NEW EXACT_CMakePresets.json SCRATCH [--reverse]`.

In the same 35-row preset file, a distinct fixture removed an
unreferenced preset while the other side edited a retained preset. The
result was identical with the sides exchanged. Editing the row that
the opposite side removed remained a delete/modify conflict. The
native draft applied the clean choice only on explicit continuation.
[Deletion receipt](../../research/vcs/KEYED_JSON_DELETE_WHISPER.json);
run the holdout with `--delete`.
