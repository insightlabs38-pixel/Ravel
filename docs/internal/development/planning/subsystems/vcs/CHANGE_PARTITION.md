# Split a frozen native Change

```sh
ravel change split mixed --revision EXACT_REVISION \
  --first documentation --remainder implementation --path docs/readme.md
ravel change source documentation
```

A split explicitly selects files from the net delta between the chosen Change revision's original base and its proposed Commit. The other partition gets every remaining changed file. Exact additions, edits and removals are supported. The named source can have advanced since freezing that revision. Both new Changes share the original base, and neither changes the source, its reviews, the index, the worktree, or ordinary refs. Use the usual Ravel author identity options when the local identity is not configured.

Both names and both immutable revisions are installed in one transaction. A name conflict or a failed partition installs neither. A file/directory transition must fit entirely in one partition; a split that would leave contradictory paths or drop unrepresented directory objects refuses rather than guessing. This is file partitioning, not hunk staging or automatic restacking of one output onto the other.

The creation receipt and the exact generated Commit both bind each partition to its original frozen revision. `change source NAME` checks that derivation, including after the source advances. A subprocess exit between both inserts and database commit left neither output visible. Exact retry reopened both and independently recombining their disjoint edits rebuilt the original proposed Tree.

## Combine frozen revisions

```sh
ravel change combine EXACT_LEFT EXACT_RIGHT --into combined
ravel change source combined
```

Combine starts with the same exact base for two distinct frozen Changes and creates a third Change whose proposal applies both net file deltas. By default it refuses overlapping file edits, incompatible file/directory structures, different bases, and empty deltas. It does not guess a merge resolution, advance either original, or read staged/working bytes. The new immutable Commit and creation receipt bind both source revision IDs; `change source` reports both. The integration fixture split and then independently combined a frozen mixed Change after its original revision had advanced. The resulting Tree exactly matched the frozen source, and a same-file overlap refused without creating a Change.

When the same file has independent changes, add `--merge-content` to use
the native bounded three-way planner against the original exact base. A
clean content merge can combine different text hunks or a compatible mode
and byte change. Do not confuse it with fuzzy patch application: competing
edits, unsupported file transitions, and ambiguous overlaps create no new
Change. The result remains a single-parent proposal at the common base,
not a merge of ordinary refs. `change source` reports `combined-content`
and both original exact revision IDs, including after a source advances.

## Restack a frozen Change without rewriting it

```sh
ravel change restack EXACT_REVISION --onto NEW_BASE --into carried
```

Restack replays the source's exact **net** file delta onto a descendant of its original base and creates a separate Change based on that exact newer Commit. It uses the existing bounded three-way planner: clean independent edits combine; overlapping conflicts identify the affected paths and publish nothing. A delta already present on the new base is refused as a no-op. The source, native refs, index, and working files are unchanged. This is a new Change at a new base, not a rewrite of the original per-revision history.

The immutable new Commit and creation receipt bind the frozen revision and destination base; `change source` exposes both. A staged fixture retained earlier pinned edits and independent newer-base bytes, then prepared a Project Change Set containing the new Change and a separate unchanged repository. The same command refused a conflicting destination without creating a Change.

## Partition one file by exact text hunks

```sh
ravel change hunks EXACT_REVISION app/config.rs
ravel change split mixed --revision EXACT_REVISION --first part-one \
  --remainder part-two --hunk-file app/config.rs --hunk EXACT_HUNK_ID
```

The preview reads two verified immutable UTF-8 files and identifies
each bounded hunk by its exact revision, path, and edit. The JSON result
retains exact bytes and line endings. Repeat `--hunk` for up to 256
selected IDs in one changed file. Whole-file `--path` selections are
still available for other files. Missing, duplicated or stale IDs,
binary data, mode changes, and unsupported text refuse before publication.
Assign the entire file with `--path` rather than leaving it with no
hunks in the remainder.

Both resulting files use the exact original base. The split verifies
that the two independently reconstructed files rejoin to the original
through the native merge planner; ambiguous recombinations fail rather
than producing an unusable pair. The original Change can have advanced,
and neither worktree bytes nor staged files are read for selection.
Both new Changes are recorded in the same transaction. Actual process
exit immediately before transaction commit left both names unpublished;
exact retry succeeded.

A separate CLI fixture started from real Git history, edited two hunks
in the 369-line `src/project_bisect.rs`, discarded its working copy
as an input, and verified both individual outputs and the entire
rejoined materialized tree. The repository tip remained unchanged.
[Exact evidence](../../research/vcs/CHANGE_HUNK_HOLDOUT.json) and
[reproducer](../../../../../../scripts/change-hunk-holdout.py).

### Shared proof within one split

Both proposed roots are deeply checked before either name is published.
The ordinary verifier now reads their common ancestry once when it fits
the joint work budget. On the 355-commit real-history fixture, process
CPU fell from 203 to 120 ms for a file split and from 189 to 114 ms for a
hunk split, with exact partition trees and unchanged atomicity. The
tiny control was flat. [Reproduction and raw evidence](../../research/vcs/CHANGE_SPLIT_JOINT_VERIFY.md).
