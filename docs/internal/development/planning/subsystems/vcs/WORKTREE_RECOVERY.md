# Worktree transitions and recovery

Ordinary regular-file branch switches and merge/replay application use a
forward-only durable local journal on qualified Linux, macOS and Windows
hosts. The exact two ref tips, active branch and index generation are
rechecked before publication. Unknown worktree entries are not overwritten.
Later sections give platform and operation-specific boundaries.

## Earlier implementation checkpoints

Initial implementation: metadata-only switch between branches whose committed tree identities match. SQLite rechecks both branch tips, the workspace's active branch, and the index generation; the active branch and a switch receipt are updated together. Pending staging blocks a switch. Dirty bytes are not rewritten. Diverting to a different tree is explicitly refused.

For the next implementation, first qualify a deterministic pure path plan: form the old/new tree diff; check mode, file/directory, case, symlink and unsupported-path boundaries; leave paths whose content and mode do not change alone; refuse a conflicting dirty or untracked path. Verify new blobs before any worktree changes. Record the expected branch tips, active workspace, index generation and per-path old/new identities in a durable operation intent.

Filesystem changes and SQLite cannot be one atomic transaction. Use a single workspace writer, held for the operation; take capability-relative paths and maintain a same-filesystem, operation-owned backup of old working entries before replacing them. Install new content without clobbering an unexpected destination. Keep a verified backup until the workspace metadata has finalized. A recovery run examines the intent and actual endpoint identities, finishes or rolls back known transitions, and leaves unrelated entries alone. It must refuse an unknown or newly modified endpoint, not infer authority from the intent. Completion updates the active branch only after the intended paths are verified. The actual physical-crash and whole-workspace guarantees are not yet implemented.

Qualify real interrupted processes at prepared, old entry backed up, new entry installed, and immediately before published metadata; confirm unrelated dirty bytes remain identical. Unsupported mounts, path aliasing, and unsafe links should refuse before visible change. Do not treat a successful metadata-only switch as evidence for divergent checkout.

Metadata checkpoint: schema v5 can now atomically persist a prepared operation and its typed ordered rows. Reopening Ravel can recover the exact intent; cancellation requires its operation ID. There is no physical apply path yet. The restore check is advisory until physical workspace operations share a writer lock; retaining the SQLite write gate alone would not serialize filesystem changes.

Worktree coordination now uses the repository's existing lock inode. Restore and journal preparation/cancellation hold it exclusively, while status and staging take it shared. Readers report the pending intent instead of projecting a clean status over a potentially incomplete update. This is a cooperative lock among Ravel processes, not a guarantee that another program cannot edit the working directory.

The Unix file executor now implements the forward path. It pins both immutable trees, stages verified payloads, commits the applying phase, and reconciles actual working and backup entries before and after each move. Recovery recognizes installed files by the operation-owned payload's inode and verified bytes, not bytes alone. Active branch and completion receipt are committed together after the final file check. Subprocess tests force exit at the applying boundary, addition, replacement backup and install, removal backup, and immediately before/after the metadata commit. The old branch remains active until that commit. A post-cut external edit is kept and leaves the operation pending.

This tranche deliberately retains the private operation directory after completion. Directory creation, completed-operation cleanup, rollback and public divergent CLI still require qualification. Existing parents must be ordinary directories on the same filesystem; unsupported transitions fail before worktree changes. Tests cover process exit, not power loss or concurrent uncooperating external writers.

Nested regular-file additions can now create missing parents. Traversal opens each component without following symlinks, checks storage volume at each level, and never removes directories during forward recovery. An interrupted checkout may therefore leave an empty directory, but will not delete unexpected contents. Process cuts now also cover creation of a missing ancestor and installation within it; insertion of a symlink ancestor before apply leaves the journal prepared and all file bytes untouched.

Schema 7 records a retryable cleanup obligation alongside each new completed switch. The cleaner derives candidate private names from the two frozen trees; it removes only known name/content/mode matches, never recursively removes the directory, and does not access worktree paths. Unexpected private bytes or names remain available. Process exits during cleanup and after the directory removal but before recording cleanup completion are covered. Early library-only schema 6 completions did not record the old tip, so their directories are intentionally not inferred or deleted.

The Unix CLI exposes this forward-only recovery: `ravel switch BRANCH`, `ravel switch --pending`, `ravel switch --resume`, `ravel switch --abort-prepared`, and `ravel switch --cleanup OPERATION`. Prepared cancellation removes only known private staging and never modifies worktree files. One more real process cut covers the durable partial staging file prior to linking; the same fixture verifies both resuming and cancelling. Windows remains metadata-only pending host qualification. No applying-phase rollback is claimed.

Merges reuse the same executor to advance the existing active ref, not to switch its name. Conflicts start a separate durable draft with exact base/ours/theirs identities and per-path resolutions. `ravel merge --pending` inspects it; `--ours PATH`, `--theirs PATH`, and `--base PATH` record choices. `--continue` converts a fully resolved draft into a verified file intent without losing the operation ID. `--abort` clears a draft or prepared transition but refuses once file application begins. After a process cut in that phase, `merge --continue` rolls forward under the same preservation rules. No conflict markers are written over unresolved files.

### Planner scaling

The default transition planner walks the two sorted path maps directly, without a separate path-union tree. Adjacent files reuse only exact directory-prefix checks already performed. Portable aliases, file/directory collisions, unsupported changed modes, path budgets, and transfer order are unchanged. In eight alternating optimized A/B pairs on 32,768 candidate paths, the planner produced the same 3,211 transitions in every run: median 44.0 → 33.6 ms for flat paths and 351.5 → 82.1 ms for nested paths. These are planner-only in-memory measurements, not end-to-end checkout time. Raw results: `../../research/vcs/TRANSITION_PLANNER_RESULTS.csv`. Reproduce with `cargo test --release --locked --lib transition::planner_tests::wide_transition_comparison -- --ignored --nocapture`.

The portable spelling helper now handles ASCII using the identical lowercase spelling directly; non-ASCII names still use the original Unicode normalization path. Exact checks covered all ASCII byte values plus composed, decomposed, and multilingual examples. For 32,768 names in eight alternating optimized primitive-only comparisons, median time fell from 27.83 to 1.69 ms for ASCII and 29.67 to 3.15 ms for 5% non-ASCII. The all-Unicode control was 36.12 versus 35.86 ms. This measures name normalization, not transactions or checkout. Reproduce with `cargo test --release --locked --lib path::spelling_tests::portable_spelling_comparison -- --ignored --nocapture`; see `../../research/vcs/PORTABLE_SPELLING_RESULTS.csv`.

## Windows regular-file checkout

Native hosted Windows checkout passed ordinary switches and all four subprocess cut boundaries. The Windows implementation uses the same retained journal and exact ref/index checks, with same-volume file identities from no-follow handles and a bounded physical-name check before worktree changes. It refuses changed paths with unsupported modes, read-only working files, aliased name casing, or unsupported parent types. The regular-file merge path now uses the same journal for fast-forward, clean three-way, and explicit recorded conflict resolutions. Portable CLI fixtures verify the real files, preserved independent refs, ordered parents, and staged resolution bytes; a separate Windows fixture cuts a fast-forward after backup. Regular-file replay and operation reversal now use that executor too. Dedicated fixtures cut resolved replay, undo and redo before and after file/ref changes, reject inconsistent source receipts before a worktree write, and check exact source choices and one-parent ancestry on restart. Native Windows job 155696200450 passed both process-cut suites, actual CLI conflict choices, undo/redo and dirty-state refusal at `75272ed`; Ubuntu x86-64, Ubuntu ARM64 and macOS also passed. Unsupported file modes and physical path aliases still refuse.

File payloads and the SQLite transaction retain their explicit flushes. The Windows implementation does not claim directory-entry persistence after an OS or power failure; the [Win32 file flush contract](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers) requires a writable file handle. Native qualification covers ordinary add/replace/remove, dirty refusal and process exits after staging, backup, install and ref commit. Linux regressions remain covered by the original cut tests and the portable CLI fixture.

## Switching between a file and a directory

Ordinary branch switches on Linux/macOS can cross a tracked regular-file
and directory boundary in either direction. Expansion stages the complete
new subtree privately, links it to retained staging identities, and installs
it with a descriptor-relative no-replace move. Collapse requires every old
tracked file and the exact expected directory shape to be present, with no
untracked entry (including empty directories). It moves the entire old
tree into a private same-filesystem backup, verifies that backup, and links
the staged new file without replacing an existing worktree entry.

The old file or tree remains private until the installed shape and workspace
are committed. Unexpected entries, dirty files, an occupied anchor or
substitute content without the exact stage identity block recovery without
discarding the original. Prepared cancellation and completed cleanup use
only recognized private entries. Older binaries cannot apply the shape or
unlink its separately named private staging. This is not recursive
overwrite, applying-phase rollback, or power-loss qualification.
Windows topology and structural changes during replay, rebase and reversal
still refuse; ordinary Windows regular-file add/replace/remove remains available.

On Linux/ext4 the 311-commit Git import dogfood exercised simultaneous
expansion and collapse, 192 sibling directories with a 96-descriptor
limit, an exact return switch, and refusal to collapse a directory holding
untracked data. The old executable refused expansion and could not cancel
or remove the active private stage; the new executable completed recovery.
Sixteen explicit process cuts cover staging, each direction's publication,
branch commit, and partially completed cleanup. Reproduce the Git fixture
with `bash scripts/checkout-expansion-dogfood.sh OLD_RAVEL NEW_RAVEL SOURCE_REPO SOURCE_REF SCRATCH`.
The native hosted matrix independently checks platform behavior.

Read-only repository verification uses the same scoped planner as recovery
for a pending operation. Both shallow and deep checks accept a valid exact
file/directory intent before mutation and after the backup cut, when the
anchor may be absent. They still refuse substituted journal rows, even if
the replacement Blob is valid and already present. The same regression
failed on the prior implementation before any mutation. That verification
fix did not expand which operations could change topology.


### Ordinary topology merges

An ordinary merge on Linux/macOS can now advance the active branch across
the same recognized file/directory transitions. A fast-forward and a clean
three-way merge keep the active name; an independent source ref is not
rewritten. Disjoint changes carry forward, and incompatible path layout
still refuses instead of inventing a resolution. Dirty old bytes and
untracked directory members block the move; child-exit recovery shares the
existing exact journal and no-replace staging. This is not authority to
replace arbitrary worktree entries, and it does not enable topology changes
during cherry-pick, rebase, undo or redo, or on Windows.

On native Linux, both merge forms survived interrupted expansion and
a subsequent fast-forward collapse. A real 294-commit Git-derived fixture
produced the identical independent Git merge tree, preserved ordered parents,
source ref and executable mode, and traversed 192 sibling directories with
a 96-descriptor limit. The incumbent refused the shift and the new CLI
refused an untracked occupant before continuing. Reproduce with
`bash scripts/structural-merge-dogfood.sh OLD_RAVEL NEW_RAVEL RIPGREP_BARE SCRATCH`
with `compat-holdout` at the pin checked by the script.

### Inspect a structural target without changing the current tree

If a platform does not support the requested in-place file/directory
transition, materialize the exact target into a fresh directory:
`ravel materialize BRANCH --into NEW_DIRECTORY`. This produces verified
files, not a second writable repository, and leaves the original refs,
worktree and pending journal untouched. The source branch is not moved.

The portable fixture now covers both structural directions with 32
siblings. It checks the native switch for Linux/macOS and the refusal
on Windows, then verifies the fresh export against the intended exact
tip. The Windows branch of this fixture is not itself authority to
enable any new in-place transition.

The [native Windows portability job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50526483192/job/155903163956)
ran this exact case successfully in both directions. The original checkout
retained its files, active branch and refs; the fresh directory held the
intended target. Linux x86-64/ARM64 and macOS passed the same checkpoint.

For an independent writable fallback on Linux, macOS and Windows, write
a named-ref backup with `ravel bundle write-refs --into history.ravel` and
run `ravel bundle restore-refs history.ravel --into NEW --checkout`. This
verifies and restores every archived branch and tag, materializes the
archived active tip, and installs the whole new directory at once. It
does not replay the old index or dirty files, change the old workspace,
or loosen in-place Windows topology guards. Add `--packed` to retain
historical Blobs in the verified pack.

A native commit can record an explicit file-to-directory or
directory-to-file replacement in one revision. Stage the replacement
files with `ravel add` and separately mark every conflicting tracked
ordinary file with `ravel rm --cached`. Commit records both operations
together. If a removal is missing, it leaves the branch and index intact.
This records the desired topology from staged bytes; it does not enable
in-place Windows structural switching.
A Change revision can capture the same explicit topology with
`change revise NAME --path NEW_FILE --remove OLD_FILE`, without moving
an ordinary branch or including unrelated staged changes.

On an independent QOI history, the older binary refused a single staged
expansion-and-collapse commit without moving the ref. The new binary
created one Commit for both changes and Git verified the reverse export.
[Receipt](../../research/vcs/NATIVE_STAGED_TOPOLOGY.json) and
[reproducer](../../../../../../scripts/native-staged-topology-holdout.sh).

For a large or partially unavailable repository, `verify --revision REV
--deep` checks that exact committed ancestry rather than unrelated
retained roots and staged content. Add `--tree-only` to verify just the
selected snapshot's file bodies; missing history remains a separate
failure and is not declared healthy. An optional `--expect-commit ID`
refuses a selector that has moved. Plain `verify --deep` still checks
the full retained repository.
Gitlinks are verified as exact typed pointers; this does not verify the
independently owned submodule repositories.
The [QOI holdout](../../research/vcs/SCOPED_NATIVE_VERIFY_QOI.json)
verified one Tree and eight Blobs in snapshot scope, compared with
379 Commits, 273 Trees and 276 Blobs in its full ancestry. Both
resolved to the identical Commit and root Tree.

Use `bundle write-refs --branch NAME --tag TAG --into BACKUP` to make
an explicitly **partial** named-ref archive without scanning unrelated
branches. Repeat selectors as needed. The archive marks the selected
scope and preserves only those named histories. If one branch is
selected it can supply both archived roles; for a wider selection,
`--archive-default` and `--archive-active` can name included branches
when the original roles were omitted. This new header requires current
Ravel readers. The ordinary all-ref archive remains byte-compatible.

The format proof compares ordinary archives byte for byte, verifies an
older reader still restores them, and confirms that it refuses the new
partial archive before publishing a checkout. The current reader then
restored the exact selected branch with the original repository offline.
[Reproducer](../../../../../../scripts/selected-archive-format-proof.sh).
