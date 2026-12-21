# Working in a standalone repository

A Ravel repository has three distinct versions of a file: the committed
version at the active branch tip, the version captured in the staging
index, and the working file. Saving a working file does not stage it.
Staging records the observed bytes and mode; it does not queue a future
read of the path. If you edit the file again before committing, the commit
still contains the staged version. This separation lets a single working
directory contain both a prepared commit and unrelated edits.

A repository can be used by itself. Joining a [Project](projects.md) does
not move it into a different history, change its active branch, or turn a
local commit into a coordinated publication.

## Initialize and identify a repository

Run the following example in a disposable parent directory. The executable
must be on `PATH`. Each command can also use `--at DIRECTORY` when changing
the shell's working directory would be inconvenient.

```sh
mkdir notes
cd notes
ravel init
printf '# Design notes\n' > README.md
mkdir src
printf 'format = "text"\n' > src/settings.toml
ravel add README.md src/settings.toml
ravel diff --staged
ravel commit -m "Start notes" --author-name Demo --author-email demo@example.test
ravel status
ravel verify --deep
```

Initialization uses an existing directory and does not turn files already
in it into tracked files. The initial name is `main`; commit before using
it as a revision in an export or starting another branch. `ravel root`
reports repository and Project context separately. In a mounted working
copy, the nearest repository is not necessarily the Project that names it.

The name and email on a commit identify its author in history. They are
not a signature or proof that a particular user was authorized to publish
a branch. When you need proof over a selected identity, use the relevant
[provenance workflow](../reference/architecture.md) rather than relying
on the human-readable author field. For scripted local identity,
`RAVEL_AUTHOR_NAME` and `RAVEL_AUTHOR_EMAIL` can supply author or
committer defaults where the command documents them. Explicit
command options take priority.

## Stage paths deliberately

Pass repository-root-relative literal paths to `add`. In particular,
running from a subdirectory does not turn the names into relative paths
from that subdirectory. Pass a path through the shell quoted if its name
contains spaces. A directory walk is explicit:

```sh
ravel add --recursive src
ravel add --recursive --include-deletions src
ravel unstage src/settings.toml
```

The first command collects ordinary files in the named scope. The second
also stages tracked paths that are now missing within that scope. It does
not turn removals elsewhere in the repository into staged changes. A
recursive scan of `.` intentionally covers the entire root; prefer specific
directories when staging a small change in a large working tree. The scan
can stop at its entry or aggregate path-name budget. The CLI exposes
`--discovery-entries` and `--discovery-path-bytes`; narrow the scan before
raising the budget when the extra paths do not belong to the commit.

Use `ravel add --safe-links LINK TARGET` on Linux, macOS, or Windows
when explicitly staging a portable symbolic link and, if needed, its
new target file. Windows recognizes admitted relative NTFS symbolic
links, not junctions or other reparse objects. The index captures literal link text without opening the
target. At commit time the target must resolve within the exact tree
being committed, not merely exist in your current working directory.
Absolute targets, escapes and link chains are not admitted. Review
`status` before committing, and use `unstage` to discard an unwanted
staged link. The first typed-link stage upgrades that repository's
on-disk index, so earlier Ravel binaries will refuse to open it.
Add `--safe-links` to a recursive scan to include admitted links in the
selected directories. The scanner treats each link as a leaf, even when
its target is a directory. With `--include-deletions`, an absent tracked
link in that scope can be staged as a deletion. The scan does not stage
files through the link or remove anything from the worktree.

`ravel rm PATH` stages a removal and removes an ordinary tracked file only
when its working bytes are clean. On Linux and macOS it can also remove
a clean, tracked symbolic link without opening or removing its target.
Use `ravel rm --cached PATH` to stage an untracking operation while
keeping the working entry. `ravel unstage PATH` only clears the index
row. It does not restore or remove working bytes.

The root `.ravelignore` controls discovery of untracked paths. The status of
already tracked paths is not hidden merely because a matching ignore rule
is added. Repositories brought over from Git can separately opt into
supported Git ignore evaluation; see [Git interoperability](git.md) for
the differences. Do not use an ignore rule as a substitute for excluding a
local secret from a staged patch or an exact artifact selection.

## Read status and differences at the right scope

`ravel status` works against the active branch and exposes staged, unstaged,
and untracked state. Use `--tracked-only` to skip untracked discovery and
`--ignored` when diagnosing ignore handling. When the question is about
an explicit set of paths, avoid scanning everything:

```sh
ravel status --path README.md --path src
printf 'README.md\nsrc/settings.toml\n' | ravel status --paths-from -
ravel diff --path src
ravel diff --staged --stat
```

Ordinary human status groups a directory whose visible changes are
entirely untracked into a row ending in `/`. It does not group a
parent that owns any tracked or staged entry. JSON, scoped, and
explicit ignored-path status continue to report the individual
paths so scripts can act on an exact spelling.

The manifest for `--paths-from` contains UTF-8 paths, one per line; it does
not contain glob expressions. The default manifest admission limit is
1 MiB. Selecting a directory prefix can still match more than one file.
A path selector is not an assertion that the selected content has been
committed or that other paths are clean.

A comparison of two commits does not need the current worktree. Use
`--name-only` with both revisions to inspect tree metadata without opening
Blob payloads. That mode answers which paths changed, not whether all
stored bytes are intact. A content comparison or a deep verification is
the right choice for the latter question.

```sh
ravel diff --from tag:baseline --to main --name-only
ravel diff --from tag:baseline --to main --path src --stat
```

Create the tag before running this example, as shown below. The two
commands deliberately answer different questions: the first identifies
affected paths, and the second reads changed content for statistics.

## Name revisions and materialize them without moving the worktree

Use a branch name for a moving ref, `@` for the current tip, `tag:NAME` for
a tag, and `commit:FULL_ID` when a job must use one exact native commit.
A Git object ID is not a native Ravel commit ID. When saving an operational
receipt, keep the full resolved ID, not a branch name or a shortened
display used in an interactive log.

```sh
ravel tag baseline --target main
ravel branch review --from tag:baseline
ravel log --from review --limit 10
ravel show tag:baseline
ravel materialize tag:baseline --into ../baseline-files
ravel verify --deep --revision tag:baseline
```

To inspect a wide branch inventory, request one sorted page at a time:

```sh
ravel --json branch --limit 64
ravel --json branch --limit 64 --after=review
```

Pass the previous page's `next_after` as the next cursor and stop when
it is null. The cursor is an exclusive branch name, so reading can continue
even if that name has since been deleted. Each page includes the active
branch and its tip as observed together, even when that name is outside
the page. Separate pages observe live state: they are not a frozen ref set.
Use a verified archive for exact ref-set preservation.

Creating a branch does not switch to it. Materializing into a fresh
directory neither moves a branch nor changes the current index. Use
`--path` to export selected paths when the recipient does not need an
entire tree. This is an export of files, not a writable repository, an
archive of all refs, or a copy of local trust settings. Choose a
[recovery format](../reference/storage.md) if the recipient must make
new commits on the original history.

Switch branches with `ravel switch review` and `ravel switch main`. Plan to
start with a clean worktree and index. If an interrupted switch is
reported, run `ravel switch --pending` before trying another write.
`--resume` continues the prepared operation without overriding an
unexpected file. `--abort-prepared` is only for a transition whose file
application has not started. Do not remove journal files manually to get
past the diagnosis. A switch is not a command for discarding edits.

`ravel restore PATH` recreates a missing ordinary file from the active
branch. Choose another branch with `--from BRANCH` or an exact Commit
or tag with `--revision REVISION`. For an ordinary file, use `--from-index`
to recover staged bytes instead of the branch version. If the file has no
staged edit, the index view uses its committed bytes. An explicitly staged
removal is not restored.

A relative symbolic link can also be restored when the host permits
checked links. Its target must resolve through ordinary paths inside
the worktree. A directory target must contain the expected ordinary
entries, without an unrelated addition. This recreates the link, not
the bytes it refers to. With `--from-index`, the target is checked
against the same committed tree plus staged changes and removals.
Ravel refuses publication if the index changes during preparation.
The [committed native restore fixture](../internal/development/planning/research/vcs/COMMITTED_CHECKED_LINK_RESTORE.json)
exercised both physical link kinds and the refusal cases.

Neither operation changes the index or overwrites an existing entry.
To compare modified files against a reference, materialize it into a
different directory and inspect the two copies. For replay and explicit
conflict resolution, use [advanced history operations](history.md).

## Diagnose instead of rewriting

- Run `ravel doctor --storage` to identify the bound object pool and
  inspect its storage representations. It does not repack or repair.
- Run `ravel verify --deep` to check bytes as well as reachable metadata.
  Use `--revision` when a nominated commit is the unit you need to verify.
- Combine `--revision REVISION --tree-only --expect-commit ID` with
  `--deep` when you intentionally need the exact tree and not its parent
  history. A successful tree-only check is not evidence that earlier
  commits, unrelated tags, or every branch are recoverable.
- For automation, request `--json` and inspect the exit status as well as
  versioned fields. Do not treat the English diagnostics or line wrapping
  as a wire format. See the [CLI reference](../reference/cli.md) for the
  distinction between an inspection receipt and a successful ref update.
