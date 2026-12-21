# Edited file resolution

On Unix, start a normal merge and inspect the pending draft. For a regular-file conflict, use `ravel merge --resolve-file PATH --using SEPARATE_FILE` to pin the supplied bytes as its resolution. Add `--executable` only if the result should be executable. The supplied file is limited to 8 MiB and is not a live input after the choice is recorded. This step never rewrites the worktree. The existing `--ours`, `--theirs` and `--base` replace a custom choice.

Keep the resolved file separate from the destination worktree path, then run `ravel merge --continue --message MESSAGE`. Existing journal checks still reject an intervening dirty destination rather than overwrite it. A prepared merge retains the chosen object through its resulting tree. Before preparation, deep verification walks all custom resolution Blobs in the draft. The first recorded file choice upgrades the repository to schema v14, so older readers refuse rather than silently ignore it. This does not add cherry-pick conflict execution or structured automatic merge.

Exact text diff and review can now render sparse changes crossing a span too large for the existing line-comparison matrix. The alternate frontier is bounded to 128 edit steps and one million comparisons, and handles only the existing capped UTF-8 text size. It retains the original algorithm and ordering for already-supported smaller diffs. This is a read-only review improvement; the automatic merge planner retains its original matrix guard. Dense, binary or over-budget cases remain explicitly omitted rather than inventing counts. The 6,000-line fixture reported exact positions and reconstructed the revised text; the CLI regression test verifies that dirty bytes are ignored for committed comparisons.

Read-only `--stat` can additionally probe sparse edits before allocating its usual bounded matrix, since only exact insert/delete counts are needed. It uses at most 16 edit steps and one eighth of the would-be matrix cell count as a comparison budget, then falls back to the normal matrix when it cannot resolve the count. Optimized 720-line sparse and dense controls both produced exact original stats; raw paired results are in `../../research/vcs/TEXT_STAT_PROBE_RESULTS.csv`.

### Exact revision comparison skips identical Trees

Standalone revision diff, commit statistics, and read-only Change review now share the paired immutable Tree walk. Matching directory names are followed far enough to recognize identical nested subtrees, even when the only top-level directory changed. Unchanged subtrees cannot contribute changed paths; they are not opened. Added and deleted files still enter the same global exact-rename pairing, including moves between different directories. This is a difference query, not a complete storage verification; use deep verification for that purpose. Staged and working-file diff semantics are unchanged.

Eight alternating ext4 pairs compared distinct all-feature debug images with exact JSON equality on every run. A real Ravel source edit took 12.36→6.82 ms; a two-file change under one common root containing 3,072 nested files took 32.29→6.32 ms. The 512-file dense flat control was 27.07→25.67 ms. The equal-tip case on the nested tree took 31.31→6.27 ms. [Raw rows](../../research/vcs/REVISION_DIFF_PRUNING_RESULTS.csv). Reproduce using `python3 scripts/revision-diff-holdout.py --before BASE --after CANDIDATE --scratch EXT4_SCRATCH --git-source . --revision f783402d0a182b750c28738f5e912c0c53f82437309530520f59ea27e4232bde`.


### Scope exact native patches

`ravel patch create --from BASE --to TARGET --path src/example --into NEW_PATCH`
includes only changed paths under the selected literal files or directories.
Repeat `--path` to combine scopes. The patch format is unchanged: staging
checks each included preimage against the independently expected recipient
tip, leaves unrelated changes alone, and never writes the working files.
Pick both sides of a move if both should be transferred.

A [real Ravel replay](../../research/vcs/SCOPED_NATIVE_PATCH_RAVEL.json)
recovered all three selected Git changes from 15,650 compressed bytes
instead of the full 74,013-byte patch. The recipient's independent commit
and later dirty file were preserved, with the native sender offline.

### Edit selected files without a registered working copy

```sh
ravel patch slice --from EXACT_REV --path examples/static --into edit-copy
# Keep the reported slice ID, then edit only edit-copy/files/.
ravel patch capture-slice edit-copy --expect-slice SLICE_ID --into edits.rvp --compact
ravel --at recipient patch stage edits.rvp --expect EXACT_RECIPIENT_TIP --check
ravel --at recipient patch stage edits.rvp --expect EXACT_RECIPIENT_TIP
```

The slice contains ordinary committed files, not a checkout or active branch.
Capture needs the source repository's exact base revision but not its own
working files. Deletions require `--include-removals`; new files must stay
under a selected directory. The independently retained slice ID pins the source
and literal selection. Staging still requires the recipient's expected active
tip and exact selected preimages. Neither operation commits or overwrites work.

The [real Ravel holdout](../../research/vcs/NATIVE_EDIT_SLICE_RAVEL.json)
captured an addition, edit and deletion in 826 compressed bytes. The recipient
replayed it offline with the source and slice unavailable, retaining an
independent commit and dirty work outside the scope.

Add `--portable` to `patch slice` and `--offline` to `patch capture-slice`
to capture changes on a separate machine with no source repository or network.
The extra file contains the pinned base Commit and required Trees, no old
file bodies or history. Ancestor Trees can disclose sibling names, modes and
object IDs, so do not treat this option as a redaction mechanism. Continue
to transmit the slice ID independently. The recipient checks actual
preimages before staging, just as for an ordinary patch.

On [Ravel and QOI](../../research/vcs/PORTABLE_EDIT_SLICE_REAL.json), offline
capture produced byte-identical patches to capture with the original
repository available. Both replays matched independent Git fixture bytes and
retained unrelated dirty work.

### Stage a scoped patch without enumerating the complete recipient tree

For a large recipient, pass `patch stage --selected-only`. This checks
every affected file's exact preimage, its ancestor directory types, and
case/Unicode aliases of selected path components before reading
replacement bodies. It retains the active-tip/index guards and never
writes the working files. It does not verify unrelated subtrees or replace
the default whole-tree admission. Local file/directory transitions still
refuse rather than completing a change the patch did not describe.

A [million-path holdout](../../research/vcs/SELECTED_PATCH_MILLION_PATHS.json)
staged one 426-byte patch with 1,048,576 unrelated paths. The normal check
hit its complete-inventory bound; selected staging succeeded, committed
the exact selected bytes, and retained a separately verified distant file.
Reproduce with `cargo test --locked --test native_patch -- --ignored --nocapture`.

### Admit exact replacement bytes separately from patch size

`patch create` and `patch stage` accept `--payload-byte-budget BYTES`.
The default remains 2 GiB. Set a lower budget for a constrained recipient
or an explicitly larger budget for large native files. The number counts
decoded replacement bodies, not compact framing, historical preimages, or
working files. Raw and compact patches use the same exact logical ID.
`--check` streams and verifies every body and the full patch footer without
a temporary object pool, index writes, or publishing any replacement object.
Read-only Project patch preflight also uses streaming verification.

A [wide compact patch](../../research/vcs/FULL_STREAM_PATCH_ADMISSION.json)
streamed 2,148,532,224 verified payload bytes from a 65,932-byte fixture.
The default and one-byte-under limits refused it; the exact explicit
budget passed. Reproduce with `cargo test --locked --lib
streams_a_real_compact_patch_past_the_default_limit_without_scratch_objects
-- --ignored`. The compact size is for this repetitive test, not a
compression claim for arbitrary data.

When actually staging, checked patch Blobs first go into a private directory
on the destination pool's volume. Where hard links are available, the verified
immutable body receives its final pool name without a second physical copy.
An existing object is verified and not replaced; systems without suitable
hard links fall back to copying. The strong stage-tip and index guard is
unchanged. The wide fixture now checks and stages the admitted payload
without creating a working file; a separate same-volume test confirms the
private and receiving record have the same inode on Unix.

### Transfer an explicit file/directory change

Use `patch create --topology --path ROOT` if an ordinary file becomes a
directory of ordinary files, or a directory collapses into one file.
Choose the whole affected literal root. The patch records each changed
path; a collapse also pins the complete old Tree. That means an independent
recipient addition, even an otherwise invisible empty directory, cannot
be discarded. Empty directories inside an expansion or collapse are refused
because the file-based index cannot represent the complete transition. Older patch readers
reject the opt-in header rather than silently applying it.

The default scans the complete recipient tree. With `--selected-only`,
stage checks touched routes and proves that every old file in a collapsed
Tree has an explicit removal without opening unrelated subtrees. Both
stage and commit leave the working path untouched, including on Windows. Materialize into a fresh
directory to see the new shape; this is not support for in-place Windows
topology changes.

The [real Ravel holdout](../../research/vcs/NATIVE_TOPOLOGY_PATCH_RAVEL.json)
replayed both directions after its sender went offline and kept an independent
recipient commit and dirty working files. The focused test rejects a
different exact Tree at the collapse site; the process-cut test checks that
a verified body never implies that the index transaction committed.

A [separate million-path test](../../research/vcs/SELECTED_TOPOLOGY_MILLION_PATHS.json)
staged, committed, and verified each structural direction beside 1,048,576
unrelated paths. The earlier whole-tree check hit its ordinary inventory
budget on this fixture. This is not support for changing Windows working
file/directory topology in place.

The [selected-only Ravel replay](../../research/vcs/SELECTED_TOPOLOGY_RAVEL.json)
also matched both paths with its sender offline and the recipient's
independent changes untouched.

The same opt-in `--topology` applies to `patch capture-slice` and
`patch capture-project-slice`. Keep `--include-removals` explicit for replaced
paths. A portable slice can capture both file/directory directions without
the original repository. The [real offline replay](../../research/vcs/PORTABLE_STRUCTURAL_SLICE_RAVEL.json)
matched the online patch bytes, then applied the exact shapes using
selected-only verification without changing the working checkout.

When histories have multiple maximal merge bases, Ravel now constructs a
deterministic private base rather than refusing every criss-cross merge.
Disagreements within the bases remain explicit conflicts; no arbitrary
base or embedded conflict text becomes an accepted version. A pending
draft is shown in both human and JSON status even if working files are
unchanged. For long text, bounded matching between unique anchors can
merge separated edits; a genuine overlap remains a conflict.

Use `ravel merge --render PATH > resolution.txt` to inspect a pending text
conflict without modifying tracked files. The rendered view keeps agreed
text outside the conflict blocks. Edit the file before `--resolve-file`;
paired conflict markers are refused unless `--allow-markers` is explicit.
The JSON form returns the rendered text and exact conflict-block count.
