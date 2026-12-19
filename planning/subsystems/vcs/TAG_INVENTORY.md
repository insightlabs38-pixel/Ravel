# Inspect native tags without scanning unrelated refs

`ravel tag --show NAME` verifies and shows a single immutable tag. For an
annotated tag it reports the exact annotation object and its Commit target
separately. `ravel show tag:NAME` continues to inspect the selected Commit.

`ravel --json tag --limit 50` lists at most 50 refs in exact case-sensitive
name order. The `next_after` name can be passed to
`ravel --json tag --limit 50 --after=NAME`; null means no more rows were
observed. Any valid name can serve as a cursor, even a name that does not
name a ref. Each call observes one current view, not a multi-call snapshot.
These commands neither change refs nor certify unselected refs.

The page counts only selected, verified rows. The byte budget may end a
page before its requested count. A single annotation above that budget
can be inspected directly. Existing creation and complete list JSON
remain unchanged; the latter continues to refuse an oversized inventory.
The cursor path seeks on the existing SQLite ref key without a migration.

Start a branch at a release without moving the current checkout:
`ravel branch maintenance --from tag:v1`. Use `commit:FULL_ID` for an
explicit Commit, `@` for the active tip or an ordinary source branch name.
A bare 64-digit branch name still names a branch in this command.
Publication verifies the native Commit closure and never moves an
existing destination.

Eight warm alternating ext4 observations used the same unoptimized
binary and 4,096 fixture refs distributed across 263 imported ripgrep
Commits. The full JSON read took 160.43 ms median (856,086 B). Reading the
last 24 matching tags took 7.49 ms (5,081 B), and an exact tag took 5.80 ms
(231 B). Every scoped row matched the complete listing. These measure
narrower queries rather than a speedup to complete verification.
The fixture imported compat-holdout at Git
`4ee6dbe422f05025a26388a8a863ba4b99e43bb7`. Reproduce with
`python3 scripts/tag-inventory-holdout.py RAVEL NATIVE_FIXTURE SCRATCH --csv OUT`.
[Raw pairs](../../research/vcs/TAG_INVENTORY_PAIRS.csv).

The same imported repository was used for a [native workflow check](../../research/vcs/TAG_BRANCH_DOGFOOD.json):
create an annotated tag at a historical Commit, inspect the exact annotation,
branch from the tag without moving the active tip, then verify the repository
deeply.
