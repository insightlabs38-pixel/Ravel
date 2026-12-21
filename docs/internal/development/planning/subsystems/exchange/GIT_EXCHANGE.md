# Local Git exchange

Use `ravel git import SOURCE --into NEW_DIRECTORY`, then `ravel --at NEW_DIRECTORY verify --deep`. Import stores complete selected local branch and tag histories and their exact Git-to-native object map; `git map FULL_GIT_ID` displays a mapping in either supported format. By default it does not populate the working tree; add `--checkout` to prepare the selected checkout as part of import. Use `ravel --at NATIVE git export --into NEW_BARE_DIRECTORY` for the reverse direction. New exports still default to SHA-1; use `--algorithm sha256` to create a SHA-256 Git repository. Both destination paths must be new. To export only one Commit and its reachable ancestry as a new branch, use `git export --from REV --branch handoff --into NEW_DIRECTORY`. The default branch for this mode is `main`. It omits other branches, tag refs and dirty working bytes; an invalid revision refuses before creating a destination.

The local adapter reads Git objects and refs without hooks, filters, remote
fetching, or opening submodule URLs. Its ordinary path handles complete
SHA-1 and SHA-256 histories, canonical trees, regular/executable files,
symlink objects, ordered merge parents, dates, and ordinary annotated or
lightweight tags. Most paths use Gitoxide; use of trusted Git for reftable
is explicit. The default decoded object limit is 64 MiB.

Use the matching section below for [large Blobs](#bounded-oversized-blobs),
[linked worktrees](#attached-linked-git-branches),
[local partial/shallow recovery](#offline-migration-from-partial-clones),
[reftable](#explicit-git-reftable-import),
[Gitlink pins](#retain-exact-independent-submodule-pins),
[metadata preservation](#opt-in-lossless-git-signature-migration), or
[non-Commit annotations](#annotated-tags-of-files-and-trees). These options
do not enable remote Git, arbitrary alternates, replacement refs,
automatic submodule checkout, or signature trust evaluation. Import and
export preserve selected Git object IDs where qualified, not original
reflogs or physical pack-compression bytes.

Import verifies and syncs every object, then commits refs and mappings together before it marks the repository ready. The new repository is not openable before that marker. If translation fails or the process is interrupted, any files left in the destination are incomplete; ordinary `ravel init` will not promote them. Inspect the failure and retry into a new destination. On Linux, macOS and Windows, export stages the bare repository privately, checks loose object names and reads back the exact refs, then publishes with a same-filesystem no-replace rename. A process interruption before publication leaves no final directory; a hidden staging directory may remain. On other platforms, an interrupted result can remain at the requested path with an incomplete marker; Ravel refuses it as an import source. Existing destinations are never replaced. The default does not flush every Git payload file. Use `git export --durable` to flush those files before publication (also the directories on Unix); this is slower and does not claim protection against every power-loss or filesystem failure.

The independent packed fixtures in both formats test exact Git refs on both sides, a real two-parent merge, annotated and lightweight tags, differing timezone offsets, executable mode, binary bytes and `git fsck --full --strict`. The separate fixture removes Git from PATH and still round-trips through the Rust adapter.

## Hand off a pinned Project to independent Git repositories

```sh
ravel --at PROJECT project git-handoff SNAPSHOT --expect EXACT_SNAPSHOT_ID \
  --component app --component library --component-format app=sha256 \
  --into NEW_DIRECTORY
```

Omit `--component` to hand off every component. Each chosen repository
has one packed bare Git branch named `main`, rooted at its exact
Snapshot Commit, with complete reachable ancestry. SHA-1 is the default
for each repository; use repeatable `--component-format NAME=sha256`
overrides for owners using SHA-256. The branches are not combined into
one Git history. No remote fetch, checkout, ref update, or dirty working
file is involved. Unrelated branches and tag refs are not copied.

`handoff.json` binds each owning repository ID, path, native Commit and
Tree to its Git format and tip. The command read-checks the resulting
Git tips and publishes the entire directory at once without replacing a
preexisting destination. The Git repositories are usable without the
original Project or repositories. A handoff is not a restorable native
Project archive: it does not convey Project refs or release authority.
The existing Git object and large Blob budgets can be raised explicitly
and apply independently to each selected repository.

Independent Git verified exact tips and ordered parent history for 825
Ravel and 381 QOI Commits, including 12,616 objects, after the three
original source directories were moved offline. It ran strict fsck on
both outputs. [Real receipt](../../research/exchange/PROJECT_GIT_HANDOFF_RAVEL_QOI.json).

Reproduce the mixed-format Git verification with
`python3 scripts/project-git-handoff-holdout.py RAVEL_BINARY RAVEL_GIT QOI_GIT RAVEL_SHA256`.
The QOI donor must have a SHA-1 HEAD; the Ravel donor uses the explicitly
selected SHA-256 Commit.

### Adopt a Git handoff as a new Project

```sh
ravel project git-adopt HANDOFF --expect-receipt RECEIPT_ID \
  --name independent --into NEW_PROJECT
ravel --at NEW_PROJECT project doctor main --deep
```

Save the receipt ID printed by the trusted export separately. Adoption
takes that ID, not an assertion from the received directory. It imports
only the exact Git Commits and their full ancestry, compares each native
Tree to the receipt, restores the selected component names and mounts,
and publishes a new Project with fresh owner IDs and one native Snapshot.
Each adopted repository can be used and re-exported once the handoff is
offline. Moved Git branch refs do not substitute for pinned Commits.
[The mixed Ravel/QOI rehearsal](../../research/exchange/PROJECT_GIT_ADOPTION_RAVEL_QOI.json)
kept both original native Commit IDs, deep-verified the new Project, and
re-exported both exact Git histories while the original handoff was
offline. Sources and existing destinations are not changed.

This is history adoption, not recovery of the original Project.
Original refs, dependency definitions, protection, builds, deployments,
and release approval are not inherited. A selected handoff starts only
with its selected components. Reproduce the offline re-export by adding
`--adopt` to the mixed-format holdout command above.

## Local performance receipts

Rust 1.85.1 optimized binary on the Linux x86-64 development runner, Git 2.56.1, three independent fresh destinations per corpus. All exports matched selected ref IDs and passed strict Git verification. These are small-corpus receipts, not platform-wide expectations.

| Corpus | Selected commits / mapped objects | Import median / max RSS | Export median / max RSS |
|---|---:|---:|---:|
| Seeded 16-file history | 96 / 303 | 0.086 s / 11.7 MiB | 0.181 s / 10.8 MiB |
| [µEmacs](https://github.com/torvalds/uemacs) master `325a8e97973729da7d288e6deb49b36afa0b252a`, two local branches | 245 / 1,620 | 0.250 s / 16.8 MiB | 0.349 s / 10.3 MiB |

The real input pack was approximately 1,000 KiB; its 58 nonlocal refs were counted but not imported. Measured RSS is OS per-child high-water accounting and includes startup. Reproduce with `python3 tests/bench/git_roundtrip.py --ravel target/release/ravel`, adding `--git-source PATH` for a local real corpus.

### Selected branch and disposable compatibility check

Use `ravel git import SOURCE --branch portable/topic --into NATIVE` to select exactly one local branch and its complete history. The native default branch adopts that name, and unrelated branch and tag objects are not imported. This can import an ordinary branch even if an unselected side branch has unsupported Git objects; it does not relax the rules for the selected history or allow unsupported Git administrative layouts.

`ravel git check SOURCE [--branch NAME] [--scratch DIRECTORY]` performs actual import, deep native verification, and reverse export in the source algorithm, comparing the exact Git HEAD and selected branch/tag IDs. The disposable check accepts up to 65,536 translated objects and 512 MiB of decoded input; the ordinary import's existing bounds are unchanged. Scratch is removed afterward on success or refusal. No existing checkout, ref, or destination is changed. The adapter still uses its local Rust implementation without launching Git or contacting a remote.

### Fresh import durability and ext4 comparison

The importer flushes each verified payload as before; only directory barriers are grouped, under the exclusive lock of a not-ready private repository. It flushes the touched shards and pool root, rechecks the selected Git refs, verifies the full native closure, then commits the mapping/refs before publishing readiness. A child exit after that SQLite commit leaves no READY; neither open nor ordinary init promotes it, and a fresh retry passed native deep verification and exported the same Git refs.

Run `python3 scripts/git-import-holdout.py BEFORE AFTER EXT4_SCRATCH` with optimized binaries. In six alternating pairs on ext4, the packed 1,536-file fixture's median import fell from 4.09 s to 1.80 s (all six faster). The 12 × 1 MiB control was 261 ms vs 270 ms (four of six faster), so no speedup is claimed there. Every receipt matched across binaries, deep checks succeeded, and the first pair in each family matched Git branches, annotated tag, and symbolic HEAD and passed independent strict fsck. See GIT_IMPORT_BARRIER_RESULTS.csv.

### Native/Git divergence before handoff

`ravel --at NATIVE git compare SOURCE --branch BRANCH --against REV` pins one local Git branch and one native revision. It reports equal, native ahead, Git ahead, diverged, or unrelated history, the exact Git/native tip IDs, per-side commit counts, and every maximal native merge base. A crisscross merge can therefore report more than one base. Dirty working files, staged paths, unrelated Git tags, and ref movement after selection are not substitutes for either pinned history. No fetch, checkout, merge, or ref update occurs.

The command translates the selected Git branch in disposable scratch with the same limits as `git check`; use `--scratch DIRECTORY` to choose the parent. Both commit graphs are inspected independently. This is an ancestry comparison, not a replacement for deep verification of native file data. The independent Git fixtures cover two merge bases, divergent/ahead/equal/unrelated histories, and corruption of the native copy of a shared commit.

Four alternating optimized ext4 pairs per fixture kept the default staged export close to the old direct writer: 163→155 ms for 1,536 small files and 417→447 ms for the 12 MiB control. Per-payload flushing was costly (small files 128 ms→1.22 s, 12 MiB 429→545 ms versus separate matched baseline runs), so it is explicit, not the default. Each timed output was checked independently for exact receipts, refs, symbolic HEAD and strict Git fsck. Add `--export` or `--export --durable` to the holdout script; raw results are in GIT_EXPORT_PUBLICATION_RESULTS.csv.

### SHA-256 compatibility

The adapter uses [Gitoxide 0.85](https://raw.githubusercontent.com/GitoxideLabs/gitoxide/gix-v0.85.0/gix/Cargo.toml)
on the same pinned Rust 1.85.1 toolchain. SHA-256 imports use an algorithm-specific
map without changing existing SHA-1 maps or native object formats. Mixed-format
compatibility mappings are refused rather than treated as primary object IDs;
see [Git's repository format specification](https://git-scm.com/docs/hash-function-transition).
Unsigned packed SHA-256 tags, merge order, published refs, and executable modes
passed independent Git strict checks; no Git executable was on PATH for the
adapter import test. Default SHA-1 export of the same native history also
passed strict fsck and compared equal on native ancestry.

A read-only round-trip at exact Ravel `develop` commit
`f06fce587c9e7888f640a29a3fef2999fedb0a2856711e2a1b3d3dc955f1ba74`
selected 219 commits and mapped 2,888 objects. Native deep verification passed
and the SHA-256 Git branch tip was reproduced exactly.
[Recorded receipt](../../research/exchange/GIT_SHA256_RAVEL_RECEIPT.json).

### Actionable refusals and independent histories

When a Commit carries metadata the native encoding cannot represent,
import/check now reports the exact Git object ID and bounded header
categories (for example signature metadata). It does not print the header
values or silently rewrite or omit them. Unsupported annotated tag
targets also report their exact tag object ID. Use an explicit compatible
branch only if that is the history you intend to exchange.

Read-only checks of independent public source on Linux used complete local
SHA-1 branches. Deep native verification and a separate
`git fsck --full --strict` passed, with an identical exported Git tip,
for [a compatible ripgrep prefix](https://github.com/BurntSushi/ripgrep/tree/4ee6dbe422f05025a26388a8a863ba4b99e43bb7)
(290 Commits, 1,428 objects) and
[the zlib v1.2.11 release commit](https://github.com/madler/zlib/releases/tag/v1.2.11)
(419 Commits, 4,855 objects). The latter selected the commit as a branch;
it did not import or verify the signed release tag.

The full pinned ripgrep input (2,381 Commits) and the pinned
[libuv v1.0.0](https://github.com/libuv/libuv/tree/v1.0.0) release history
(2,998 Commits) refused instead of publishing a lossy history. A separate
metadata-only scan found signature headers in 982 of the pinned ripgrep
Commits. These are compatibility checks, not import speed comparisons.
[Exact refs and receipts](../../research/exchange/GIT_INDEPENDENT_HISTORY_RECEIPTS.json).

## Import an immediately usable working tree

Add `--checkout` to `ravel git import SOURCE --into NEW_DIRECTORY` (also
works with `--branch NAME`). The selected active branch is materialized
from its verified native objects, never from the Git working tree. Staged
or dirty Git work is not copied, and no Git hook or filter runs. Ordinary
import without the option still installs history only.

On Linux, macOS and Windows the new repository and its worktree are
prepared together before one no-replace directory publication. A failed
checkout or earlier process interruption cannot expose a usable
repository at the requested name. Other hosts still require READY.
Unsupported tip modes refuse, including Git symlinks and, on non-Unix,
executable modes. The refusal names the exact path and unsupported mode.
The real ripgrep tip identifies `HomebrewFormula` as a symbolic link;
history-only import still verified all 290 commits. These objects may still
exist in imported history.
Use history-only import if the selected worktree cannot be represented.

The local SHA-1 and SHA-256 tests compare the exact selected IDs, binary
and text bytes, clean native status and unchanged dirty Git source.
Linux process cuts cover writing files and the last boundary before the
directory move. The real ripgrep holdout retained the original link in
history after explicitly removing it at a new disposable tip; the
original link-bearing tip correctly refused checkout. Six alternating
pairs for that history and six with a 16 MiB opaque file matched native
receipts and every path, payload, and executable mode with Git's archive.
The one-command path was not faster than import plus materialize plus
copy on this ext4 test (1.93→1.98 s and 1.91→2.60 s median). The benefit
is one exact safe publication, not latency.

[Raw comparisons](../../research/exchange/GIT_POPULATED_IMPORT_RESULTS.csv).
Run `python3 scripts/git-populated-import-holdout.py OLD NEW RIPGREP_BARE EXT4_SCRATCH`
with the pinned `compat-holdout` ref. Linux executable SHA-256:
`e38e9cfd53eda424cdb8f000eff36cb1545cffe51fc3812fe28b35cbad61b753`
and `2ef36cd382a58f9996979a27123aef4a80d348e0ef658f3850cd36d62b9b8e3e`.

## Inspect a source before translating it

`ravel --json git inspect SOURCE [--branch NAME]` reads the exact
selected local refs and walks their metadata closure without creating
a destination or disposable native store. It checks bounded metadata
identities, required object kinds, and the existing gates for unsupported
headers, modes and annotation types. For Blob bodies it reads only
the Git header, recording the declared sizes. It does not make a claim
about canonical round-trip encoding, worktree population, full Blob
verification or signature trust.

The structured report distinguishes clear metadata checks, the first
unsupported object, and a reached inspection budget. It never prints
signature field values. A ref change during observation refuses the
report. A clear inspection means that the read-only checks found no
blocker; use `git check` for an actual exact disposable round trip and
`git import` only when ready to publish a destination.

The [real source receipt](../../research/exchange/GIT_SOURCE_INSPECTION.json)
inspected 1,428 objects at the compatible ripgrep tip (570 Blob
headers), then separately checked the complete exact round trip.
The full-history tip refused for the same signed Commit in both
diagnostic and exact checks. The inspected source and scratch
directories were unchanged. Reproduce with
`python3 scripts/git-source-inspection-holdout.py RAVEL RIPGREP_BARE SCRATCH`.

An explicit local `--branch NAME` also selects the authoritative source
in a detached checkout. The ambient detached Commit is not imported
implicitly. With no branch selector, a detached source is still refused.
The [independent ripgrep receipt](../../research/exchange/GIT_DETACHED_SELECTION.json)
compares inspection, native import, exact deep verification and Git
re-export of the selected 290-Commit history while the source HEAD
remains detached at a different signed history. No Git ref or working
file was moved by Ravel. Reproduce with
`python3 scripts/git-detached-selection-holdout.py RAVEL RIPGREP_BARE SCRATCH`.

### Count known migration blockers

For planning, add `--summarize-blockers` to `git inspect`. The usual
inspection stops at the first unsupported object. The census continues
over the selected local graph and counts distinct affected objects by
category, with one exact example object ID per category. A Commit can
appear in more than one category; multiple signature headers on one
Commit do not increase its count in that category. Gitlinks count once
per affected Tree, and their external repository contents are never opened.

The selected ref set is checked again before reporting. A partial budget
result marks its counts incomplete; malformed or missing required local
metadata still fails. This neither reads Blob bodies nor checks
signatures, and it does not predict losses or claim a verified native
conversion. Use `git check` for the exact isolated conversion.

On the complete selected ripgrep history, an independent Git header
walk counted 982 Commits with signature metadata among 2,381 exact
Commits. The census matched that count across 14,262 metadata objects
and Blob headers; the separate compatible prefix reported none. The
full tip still refused native conversion. [Exact diagnostic receipt](../../research/exchange/GIT_BLOCKER_CENSUS_RIPGREP.json).

## Opt-in lossless Git signature migration

`ravel git import SOURCE --branch BRANCH --preserve-signed --into NATIVE`
translates the selected native history while retaining original Git commit
signature headers as opaque data. Use `git check --preserve-signed` to
exercise the same translation and reverse export in disposable scratch.
Strict import refuses signed objects; the read-only census reports them.

A signed native Commit has a distinct identity even when the tree, parents,
author, committer and message match another signature or an unsigned Commit.
Ordinary native Commit bytes are unchanged. An older Ravel rejects the
new signed Commit payload rather than interpreting it as unsigned. Prefer
current Ravel when opening a bundle or pool containing these records.

Export the history with its original Git object format (`--algorithm sha1`
or `--algorithm sha256`). Ravel requires the reconstructed Git object name
to match the original exactly and refuses a different format or edited
signed payload. An ordinary native descendant receives no imported
signature. Ravel does not sign, validate trust in, or reinterpret preserved
Git signatures. Verify them with Git and your existing trust configuration.
With `--preserve-signed`, Ravel also retains
[embedded Git merge tags](https://git-scm.com/docs/signature-format).
An embedded annotation must name an actual ordered merge parent; it does
not add a tag ref. `show --json` reports the source tag name and the exact
native parent. Bare export checks the binding and reconstructs the full
Git Commit, including header order. Older readers refuse this new
extension; previous unsigned, signed-only and encoding witnesses retain
their original bytes. Signature trust remains Git's job.

Real Git SSH-signed tags merged into independently signed Git Commits
in both object formats round-tripped byte-for-byte after native backup
and offline restore. Git verified the returned Commit and tag. A wider
QEMU v2.10.0 trial (55,397 Commits) hit a separate portability boundary:
history contains `hw/misc/aux.c` and `include/hw/misc/aux.h`, which native
worktrees reserve as Windows device basenames.

### Retain Windows device basenames as Git objects

Use `--preserve-device-names` explicitly on import and bare export for
histories that contain otherwise ordinary names such as `aux.c`.
These names are still refused by native worktree operations on every
platform, and the import option cannot be combined with `--checkout`.
It does not admit control characters, internal names, traversal, streams,
trailing dots or spaces, or case-colliding components. An explicitly
selected portable path can still be materialized from the same commit.

Independent Git verified real SSH-signed commits after offline reverse
export in both Git object formats. A full ripgrep branch (2,381 commits,
14,262 total objects) preserved all 982 signed commits and the exact Git
tip; native deep verification and independent Git fsck both passed.
These prove preservation, not trust in the ripgrep signing keys.

Omit `--branch` to include local tags. With `--preserve-signed`, ordinary
annotated tags of Commits retain Git's signature armor and exact source
tag ID. `tag --show NAME --json` separates the release message and states
that Git signature trust was not evaluated. Native archive/restore
preserves the annotation. Ordinary Tags keep their bytes, while old
readers reject the new signed annotation rather than stripping it.
To retain annotated non-Commit targets, also select
[`--preserve-object-tags`](#annotated-tags-of-files-and-trees).
Lightweight non-Commit refs are not admitted.

Independent Git verified real SSH signatures after a native backup and
offline reverse export on both Git formats. A separate full
[zlib release migration](https://github.com/madler/zlib/releases) kept all
1,016 Commits and both original PGP-signed tags byte-for-byte. Git fsck
passed with the sender offline; this does not assess zlib signing trust.
Reproduce the holdout in a disposable bare SHA-1 repository: fetch
`refs/tags/v1.3.1` and `refs/tags/v1.3.2` from zlib without other tags, and
point local `main` and HEAD at the latter's peeled Commit.
[Receipt](../../research/exchange/GIT_SIGNED_RELEASE_TAGS.json) and
[reproducer](../../../../../../scripts/signed-git-tags-holdout.py).

Format references: [Git signature format](https://git-scm.com/docs/gitformat-signature)
and [Git object-format transition](https://git-scm.com/docs/hash-function-transition).

## Import a pinned set of branches and tags

Use `ravel git import SOURCE --ref-set pins.json --into NEW` to import
several exact branch histories and selected tags together. This is useful
for an approved migration or an offline handoff after the source moved
or deleted its refs. It uses the named local object store, not its
advertised branches, tags, or HEAD. It does not fetch missing objects.

```json
{
  "schema": 1,
  "algorithm": "sha256",
  "head": "release",
  "branches": [
    {"name": "release", "oid": "FULL_SHA256_COMMIT_ID"},
    {"name": "review/topic", "oid": "FULL_SHA256_COMMIT_ID"}
  ],
  "tags": [{"name": "reviewed", "oid": "FULL_SHA256_TAG_OBJECT_ID"}]
}
```

Use literal full lowercase IDs in the local object's algorithm.
Branches must name Commits. For an annotated tag use the tag object,
not the peeled target. `head` must be one of the selected branches.
Ordinary explicit preservation, packing and checkout options still
apply. No branch is published if any selected root or dependency fails
verification. The manifest names the intended roots; it does not
prove that they are trusted or that the sender previously advertised them.
Ref names must be unambiguous on case-insensitive filesystems.

The [real QOI receipt](../../research/exchange/GIT_PINNED_REF_SET_QOI.json)
restored three independent branch tips and 383 Commits from a disposable
object store after its refs were removed. The source was offline for
reverse export. Exact refs, ordered parents, deep native validation
and strict Git fsck matched. Reproduce with `scripts/git-ref-set-holdout.py`.

Capture approved current names with
`ravel git capture-ref-set SOURCE --head main --branch review --tag v1 >pins.json`.
It reads those names twice and writes the import manifest to stdout,
without verifying or fetching object bodies. The selected local ref store
can be loose or packed files. It does not lock a shared source or prove
that all selected names were atomically moved together. Review the
recorded IDs before trusting them; import verifies the full closure.

For a local reftable, add `--reftable` to explicitly authorize trusted Git
to read only the selected full names. A missing name does not match a
descendant, and a symbolic selected ref is refused. The [QOI receipt](../../research/exchange/GIT_REFTABLE_SELECTED_QOI.json)
retained two branches and one tag amid 10,131 unrelated refs, preserved
the recorded tip after that source ref moved, and passed strict Git fsck
after exporting to a new reftable with the original offline.

Combine the manifest with `--local-partial` and repeated
`--missing-from LOCAL_GIT` to restore approved roots from complementary
offline stores. The source can have no local branches. Only the manifest
chooses branches and tags; donors provide missing exact objects, and no
promisor remote is consulted. The source shallow boundary and config
stay unchanged.

[Real Ravel and QOI receipts](../../research/exchange/GIT_PARTIAL_PINNED_REF_SET.jsonl)
recovered 597 and 379 exact Git Commits, with two refs each. A depth-four
blobless source and either donor alone were insufficient. Reproduce with
`RAVEL_REF_SET=1 bash scripts/git-shallow-partial-holdout.sh RAVEL REPO COMMIT`.

## Pinned inbound Git bridge

Create an inactive branch with a preview, then repeat without `--plan`:

```sh
ravel --at NATIVE git bridge-fetch GIT_SOURCE --branch main \
  --expect-git EXACT_GIT_ID --into git-upstream --plan
ravel --at NATIVE git bridge-fetch GIT_SOURCE --branch main \
  --expect-git EXACT_GIT_ID --into git-upstream
```

Advance it by adding `--expect-local CURRENT_NATIVE_ID` and using the new
exact Git ID. The command remembers its local Git directory, upstream branch,
import mode and native result. It rejects unrelated branch names, current
working branches, stale pins, rewinds and divergent histories. A genuinely
new or rewritten line can be reviewed under a fresh inactive native branch.
An exact retry verifies the retained native closure without translating it
again. Pass `--preserve-signed` consistently for signed Git history.

Preview uses disposable scratch. The bridge never writes the Git repository,
contacts a remote, switches a worktree or implicitly merges native changes.
The result can be reviewed or integrated with normal native operations.

The [real two-step fixture](../../../../../../scripts/git-bridge-real-holdout.sh)
previewed and created an inactive branch from 14,194 Git objects, then
advanced seven commits to 14,262 objects and 982 signed commits. A repeat
did not move the ref; staged and dirty native work was unchanged. An
offline Git export preserved the exact upstream tip and passed Git fsck.


For an existing inbound tracking branch, `--reuse-boundary` can reuse
exactly its prior verified Git/native tip. It still checks that the Git
branch advances that tip, verifies the old Git Commit and exact local
mapping, and re-verifies the complete new native closure before the
ordinary guarded ref update. It does not trust arbitrary cached mappings,
fetch missing data, or combine with a disposable `--plan`.

In [four paired Ravel history handoffs](../../research/exchange/GIT_BRIDGE_BOUNDARY_REAL.jsonl),
the full path observed 8,149 Git objects and the reused path 1,125
(including the exact previously confirmed tip). Both reached the same
native ID, and independent Git exports preserved the exact source tip.
Observed local bridge times were 11.5–17.1 seconds versus 1.3–1.7 seconds.
A separate fixture recovered a fast-forward after the earlier Git Blob
was no longer available, using the already verified native history.
Counts describe this translation, not the size of the retained repository.

## Explicit outbound bridge to local bare Git

```sh
ravel --at NATIVE git bridge-push BARE_GIT --branch main --from branch:review \
  --expect-native NATIVE_ID --expect-git CURRENT_GIT_ID --plan
ravel --at NATIVE git bridge-push BARE_GIT --branch main --from branch:review \
  --expect-native NATIVE_ID --expect-git CURRENT_GIT_ID
```

Use `--expect-absent` instead of `--expect-git` only when creating a new
branch. The destination must be a local bare repository without registered
worktrees. Writing is currently Unix-only; preview and ordinary fresh
`git export` are available on supported Windows hosts. Divergence is
refused before a destination object is installed. A matching fast-forward
uses Git's checked ref transaction after validating the entire translated
closure and syncing newly installed loose objects. Native refs do not move.

Use `git bridge-push --reftable` for an explicitly approved bare
reftable. Writable publication remains Unix-only. The branch type and
old ID are checked under [Git's prepared ref transaction](https://git-scm.com/docs/git-update-ref),
so a symbolic alias cannot be substituted for the intended direct branch.
The command refuses a configured hooks path or reference transaction hook
rather than bypassing it. Other refs stay unchanged.
The [real bidirectional reftable holdout](../../research/vcs/GIT_BRIDGE_REFTABLE_OUTBOUND_RAVEL_QOI.json)
validated SHA-1 QOI and SHA-256 Ravel with both exact tips and strict Git fsck.

Bridge push and its read-only plan accept an independent
`--object-budget` for native verification and translation. A narrow
budget refuses before installing a destination object or changing its
ref. An explicit `--preserve-device-names` carries previously retained
special names such as `aux.c` only into the bare Git object graph. No
worktree or filesystem device is opened through those names.
The [budgeted ripgrep replay](../../research/vcs/GIT_BRIDGE_OBJECT_ADMISSION_RIPGREP.json)
admitted exactly 14,262 objects; a budget of 14,261 refused.

In the real ripgrep fixture, preview left the destination unchanged, then
only 68 absent Git objects were installed from the 14,262-object exact
closure. The new Git tip matched the upstream object exactly, and independent
Git fsck passed. A native process-cut test verified that the original Git
ref remained intact after object writes; the retry needed no new objects.

[Exact two-way evidence](../../research/vcs/GIT_BRIDGE_ROUNDTRIP.json) and
[outbound reproducer](../../../../../../scripts/git-bridge-outbound-real-holdout.sh).

### Fresh linked export on Linux and macOS

Imported tips with ordinary relative links can be exported with
`ravel materialize REV --into NEW_DIR --safe-links`. This is a fresh plain
tree, not a repository or a worktree switch. Exact link text is preserved
only when the target is in the exported tree. An explicitly selected
directory alias requires its entire plain directory target to be selected.
Links that are absolute, escaping, dangling, point through another link,
or alias a directory containing links are refused before publication.
Default materialization and Git's `--checkout` behavior are unchanged.

The 290-Commit ripgrep fixture retained its real
`HomebrewFormula -> pkg/brew` directory link. Independent Git compared the
exact bytes/modes or link target for all 63 leaf entries; the original
default export still refused this tip. [Receipt](../../research/exchange/LINKED_EXPORT_RIPGREP.json)
and [reproducer](../../../../../../scripts/linked-export-holdout.py).

### Attached linked Git branches

`ravel git import LINKED_WORKTREE --linked-common PRIMARY_REPOSITORY
--into NEW_REPOSITORY` imports the exact attached branch and its ancestry
from the explicitly approved common Git store. With `--branch`, the
attached branch must match that expectation. Other branches and tags are
not implicitly imported. A fresh destination is only published after the
common refs and the linked control relationship have been rechecked.
Local dirty files, the Git index, advisory worktree configuration and
concurrent Git working directories are not imported or changed. Add
`--checkout` for a regular supported native working tree. This option does
not change the read/write Git bridge, which still requires its independent
ordinary/bare profiles. For a detached linked worktree, add
`--from-commit FULL_GIT_ID`. That ID must match the worktree's detached
HEAD, not the common repository's current branch; Ravel restores it as
native `main`. It rechecks the bidirectional linkage and HEAD before
publication. Git's [worktree controls](https://git-scm.com/docs/git-worktree)
and [repository layout](https://git-scm.com/docs/gitrepository-layout)
describe the attached/detached distinction and relative links.

The real SHA-256 Ravel and SHA-1 ripgrep fixtures imported 355 and 290
commits respectively. Both common directories were then taken offline;
independent Git checked the reverse exports, including their exact branch
tips and full fsck. [Receipts](../../research/exchange/GIT_LINKED_HOLDOUT.jsonl)
and [reproducer](../../../../../../scripts/linked-git-import-holdout.sh).

A detached linked clone with Git's relative controls still imports after
the entire checkout and common store move together. [The real holdout](../../research/exchange/GIT_DETACHED_RELATIVE_WORKTREES.jsonl)
covered 649 SHA-256 Ravel Commits and 379 SHA-1 QOI Commits, including
219 retained QOI signature records. Both worktrees and common stores were
offline during deep verification and exact reverse Git export; both
passed independent strict Git fsck. No Git signature trust was evaluated.

Windows projects ordinary bytes from Git executable entries without
claiming a POSIX permission bit on disk. The logical native mode stays
in the Commit and staged replacements inherit it, so an independent Git
export retains mode 100755 after a Windows edit. Case aliases, read-only
replacement, symlinks and structural in-place switches remain under
their existing guards. Git's own Windows interoperability similarly
distinguishes tracked mode from [filesystem mode reporting](https://git-scm.com/docs/git-config#Documentation/git-config.txt-corefileMode).

### Bounded oversized Blobs

Pass `--large-blob-budget BYTES` to Git import or export to allow explicitly
budgeted Blobs larger than the native Gitoxide buffered-object path. The
budget counts each unique oversized Blob once for that operation; Git
metadata retains its existing bounded native decoder. Import uses the
trusted local Git executable for Blob streaming only, with no replacement
refs, lazy fetch or prompts, and independently verifies the Git object ID
and exact length before installing native refs. Export streams verified
native bytes into Gitoxide's object database. The ordinary small-object
path neither invokes Git nor changes compatibility. Native Ravel does not
claim a particular peak memory bound for the external Git process when
Git itself unpacks arbitrary delta chains.

The focused packed SHA-256 test transfers 65 MiB + 131 bytes, refuses
a budget one byte too small, and independently verifies the reconstructed
Git object and Commit. A separate packed SHA-1 holdout contained 91,741,072
bytes of real executable assets without running them. With the source
offline, reverse export matched the exact Git refs, object IDs, and
independently checked payload bytes. [Receipt](../../research/exchange/GIT_LARGE_BLOB_HOLDOUT.json)
and [reproducer](../../../../../../scripts/git-large-blob-holdout.sh).

### Complete a shallow branch offline

`ravel git import SHALLOW --complete-donor COMPLETE --into NEW_REPOSITORY`
uses the shallow repository's attached branch (or its explicit `--branch`)
as the authority for the exact Commit ID. Every Git object comes from the
explicitly selected complete donor of the same object format. Donor branch
names and later tips are not substituted. Missing parents refuse; every
byte of the full reachable Git history is checked by the normal exact
translator. No implicit fetch occurs, the shallow source is not changed,
and neither partial clones nor alternate object stores are enabled.

The real ripgrep clone exposed three shallow Commits. Using its complete
offline donor reconstructed 290, and independent Git accepted the exact
original tip and checked the exported object graph after both inputs
were moved away. [Receipt](../../research/exchange/GIT_SHALLOW_HOLDOUT.json)
and [reproducer](../../../../../../scripts/shallow-git-donor-holdout.sh).

For a fresh export containing both symbolic links and explicit Gitlink
donors on Linux or macOS, use `ravel git materialize REV --bind PATH=LOCAL_GIT
--safe-links --into NEW_DIR`. Each link must remain within its owning
repository's mount. Links that enter or leave another mount, or alias a
directory containing an independent mount, are refused before publication.
This never follows a donor worktree, a submodule URL, or a chain of links.

The [QOI + ripgrep composition](../../research/exchange/GIT_COMPOSED_LINKS_QOI_RIPGREP.json)
retained both the superproject's relative link and ripgrep's actual
`HomebrewFormula -> pkg/brew` link. Independent Git matched the donor's
file bytes, modes, and link text with the original superproject checkout offline.

### Retain exact independent submodule pins

`git import --preserve-gitlinks` records Git's typed submodule entries and
their original commit IDs without reading any submodule repository.
`git gitlinks [REV]` lists paths, source object formats, and exact pins.
A same-format Git export reconstructs the original tree entry and commit
without needing the independently owned submodule content. Default
import stays strict. With explicit preservation and `--checkout`, a
compatible tip with only historical Gitlinks can be materialized. Any
Gitlink in the selected tip still refuses checkout before publication.
Ravel neither executes `.gitmodules` nor fetches a referenced repository. Older readers that
do not know the new native Tree mode reject the affected graphs. For the
meaning of the original pointer, see
[Git's submodule specification](https://git-scm.com/docs/gitsubmodules).

The same explicit switch works with `--linked-common` and
`--complete-donor`. These bounded import profiles still use only their
selected branch and approved Git store. Neither opens submodule donors.
The checkout rule depends on the selected tip, not older commits; the
SHA-1 and SHA-256 regressions preserved the exact older submodule pin
and independently matched the offline reverse exports.

A real Espressif components migration preserved 1,473 Commits and all
26 Gitlinks at the selected tip across an offline reverse export. Git
independently matched the original tip, typed entries and target IDs,
and passed strict fsck. Ravel preserved the exact Git witness data of
806 signed Commits. No submodule repository was cloned.
[Receipt](../../research/exchange/GITLINK_HOLDOUT.json) and
[reproducer](../../../../../../scripts/gitlink-import-holdout.sh).

A separately authorized complete donor can be imported at an exact
Gitlink ID with `git import DONOR --from-commit FULL_ID --into NEW`.
This is also useful for detached or historic commits that no source ref
currently names. It installs native `main` at that exact Commit and
omits the donor's branches, tags and later changes. Add `--checkout`
for a mode-compatible independent working tree. No Gitlink path or URL
is automatically resolved.

The QOI pin from the Espressif example yielded 379 Commits, not the
donor's later tip. A new native Project composed that pinned repository
with an independent app. Its nine materialized files excluded a later
dirty library edit; Git separately verified the exact historical export.
[Receipt](../../research/exchange/GIT_PIN_PROJECT_HOLDOUT.json) and
[reproducer](../../../../../../scripts/git-pin-project-holdout.sh).

Use `ravel git materialize --bind deps/tool=/local/tool --into FRESH`
from the native superproject when you have an explicitly approved local
Git donor for each recorded pin. The donor's current branch is irrelevant:
Ravel verifies only the exact pinned Commit and its snapshot contents,
not the donor's history. A combined new plain directory is published only
after verifying both original and bound content; no working copy or ref
is changed. Bind every nested Gitlink using its full output path, for
example `--bind deps/tool/vendor/codec=/local/codec`. The order of flags
does not matter. Missing, duplicate, and unused bindings refuse the
entire output. Unlike [Git's recursive submodule workflow](https://git-scm.com/docs/gitsubmodules),
the command never follows URLs or creates nested Git worktrees.
Set `--donor-budget BYTES` to bound total decoded donor bytes. To recover
Blobs larger than 64 MiB, also supply `--large-blob-budget BYTES` to opt in
to streaming through trusted local Git. Oversized bytes count against both
budgets, across all bound snapshots. The dedicated SHA-256 test checks
a packed 65 MiB donor and an exact Git object-ID match, with independent
under-budget refusals for both controls. Donor symlinks remain unsupported.

The QOI holdout exported ten exact files from the plain parent plus bound
donor, with the parent's Git source offline. It decoded 53,843 donor
bytes from the historical Commit and current tree, not the donor's complete
history. [Receipt](../../research/exchange/GIT_BOUND_TREE_HOLDOUT.json)
and [reproducer](../../../../../../scripts/git-bound-tree-holdout.sh).

### Explicit Git reftable import

Use `git import SOURCE --reftable --into NATIVE` for an ordinary local
Git repository that stores refs in reftable. The trusted Git executable
reads the authoritative refs; Gitoxide still reads and validates objects.
The source stays in reftable format. Ravel checks both the capture and the
pre-publication reread and does not fetch, read Git configuration
includes, rewrite refs, or import reflogs. The usual detached-HEAD
`--branch`, signed-history and object-budget options remain available.
The default adapter still does not execute Git to read refs.

To write that physical format as well, run
`git export --reftable --algorithm sha1 --into NEW_BARE_GIT`. The trusted
Git conversion runs only inside Ravel's private build directory, after
exact object and files-ref translation. Ravel rereads every head, tag
and HEAD from the new backend before publishing the directory. The
default files layout is unchanged. `--from`, `--durable` and the explicit
large-Blob budget compose with reftable export.

The [QOI holdout](../../research/exchange/GIT_REFTABLE_QOI.json) preserved
379 Commits, two heads, one tag, and all source table bytes with Git 2.56.1.
After the sender was moved aside, independent Git matched both the
files and reftable exports, passed strict fsck, and verified the new
reftable itself. To reproduce, fetch the pinned Commit into a
bare SHA-1 reftable in `refs/heads/main`; set `holdout-older` at
`main~50` and the tag `holdout-pin` at `main`.
[Reproducer](../../../../../../scripts/reftable-git-holdout.py) and
[Git reftable format](https://git-scm.com/docs/reftable).

## Annotated tags of files and trees

Use `git import --preserve-object-tags` to retain annotated Git tags of
Blobs, Trees and nested Tags. This is independent of `--preserve-signed`
and `--reftable`. Ordinary imports retain their previous rules. Lightweight
non-Commit refs are not admitted. These tags do not become Commit revisions
or qualify for native Commit-tag signing.

Use `tag --show NAME` to inspect the immediate target kind and
`tag --extract NAME --into NEW` to write the exact Blob or portable Tree
after peeling nested annotations. Extraction neither moves a ref nor
confers trust in an imported signature. Repository archives retain the
whole tagged closure; same-format export preserves the original Git IDs.

The packed SHA-1 and SHA-256 fixtures include an orphaned tagged Blob.
A separate QOI reftable holdout recovered 379 Commits and four tags from
an offline native archive, then reproduced all six Git refs and passed
independent strict `git fsck`.
Reproduce with `bash scripts/git-object-tags-holdout.sh RAVEL QOI_BARE SCRATCH`
using main at `97bacc86a9c4abf5a2d452102dc26546c4c670b9`, the known
older holdout head and the original lightweight pin.

## Offline migration from partial clones

Use `git import PARTIAL --local-partial --into NEW` to import exact local
data from a Git partial clone. `--branch NAME` can succeed offline even
when other refs have missing objects. This does not fetch from a promisor
remote. A missing selected object reports its exact Git ID and does not
publish the destination.

Add `--missing-from LOCAL_GIT` for an explicitly trusted offline object
store. Repeat the option to consult several stores in that order. Each
may be complete, shallow, or partial: two partial clones can jointly provide exact
objects neither has on its own. The donor refs never enter the result,
and an invalid known object is not treated as a miss. All object formats
must agree; repeated paths and attempts to borrow from the source itself
refuse. No promisor remote or alternates are consulted.
The selected source still supplies authoritative refs and locally
available objects. The donor supplies only objects absent from that
source, with exact type, size and content verification. A damaged local
object is not replaced by the donor. The native repository stands on
its own after import; it does not retain a donor or remote dependency.
This composes with `--reftable`, `--preserve-signed`, and the ordinary
object checks and resource budgets.

The same offline mode supports a source cloned with both
[Git's depth and object filters](https://git-scm.com/docs/git-clone).
Ravel checks the recorded shallow boundary but walks the actual parent
IDs, rather than publishing boundary commits as new roots. A shallow
donor can provide tip-only Blobs while a separate earlier store supplies
the missing ancestry. If either part is missing, nothing is published.
This does not create a native shallow history or change a Git checkout.
Run `bash scripts/git-shallow-partial-holdout.sh RAVEL GIT_REPOSITORY REVISION`
to exercise the exact offline round-trip.
The [Ravel and QOI receipts](../../research/exchange/GIT_SHALLOW_PARTIAL_OFFLINE.jsonl)
retain 589 and 379 ordered Commits respectively, including QOI's three
shallow boundary Commits. Neither donor sufficed alone, and both exports
passed independent strict Git verification.

The integration fixture uses real Git blobless clones in both object
formats, with the configured origin offline. See also the [Git
partial-clone design](https://git-scm.com/docs/partial-clone); Ravel
does not treat Git's promises as permission to retrieve missing bodies.
Reproduce the larger checks with
`bash scripts/git-partial-local-holdout.sh RAVEL COMPLETE_GIT SCRATCH files`
(or `reftable` with recent Git).

QOI (379 Commits) recovered 276 absent Blobs through a reftable source.
Ripgrep (2,381 Commits) recovered 5,207; its 982 signed Commit objects
remained exact. Both used real blobless clones, byte-identical original
pack inventories, native deep verification, exact offline re-export and
independent strict Git verification.

## Exact legacy commit-message encoding

`git import --preserve-encoding` admits a declared Git message encoding
without transcoding or losing the original message bytes. It composes
with explicit signature preservation and keeps exact same-format reverse
export. This uses a new witness variant only for encoded objects; ordinary
and previously supported signed-only native Commit bytes are unchanged.

`show --json` reports the original encoding and message bytes alongside
display text. Native display understands ISO-8859-1 and otherwise falls
back to UTF-8 replacement for unknown bytes; the stored bytes remain
authoritative. Imported metadata makes no claim of signature trust.

Both Git object formats passed exact independent Git round-trips after
native offline archive restore. A QOI holdout retained 380 Commits,
including 219 signed source Commits and an added Latin-1 change.
Reproduce with `bash scripts/git-encoding-holdout.sh RAVEL QOI_BARE SCRATCH`.

### Larger packed interoperability holdout

Use `--compact-blobs` to import ordinary Git history directly into the
existing verified native Blob pack format. Small encoded records are
spooled privately, and only object identities and offsets are sorted in
memory. The importer does not first write a loose copy of every Blob.
Existing pack bounds split the input into verified packs automatically.
Explicit oversized streaming inputs and tiny Gitlink witnesses stay
loose. Neither Git nor native IDs change; native packs require an
existing pack-aware reader.

The [paired Ravel and QOI runs](../../research/exchange/GIT_COMPACT_IMPORT_REAL.jsonl)
reproduced the same Git and native histories. Allocated pool storage
fell from 102.43 to 42.00 MB for Ravel (597 Commits), and from 5.89
to 3.74 MB for QOI (379 Commits). Independent Git strict checks passed.
These are final pool sizes, not peak temporary space or benchmark claims
about every filesystem. Reproduce with
`scripts/git-compact-import-holdout.sh RAVEL GIT_REPOSITORY REVISION SCRATCH`.

The explicit large-Blob path round-tripped one real 544,122,880-byte Rust
toolchain tar in both SHA-1 and SHA-256 repositories. The packed inputs were
about 189 MB; a fresh reverse Git export reproduced the exact tip and Blob
and passed independent `git fsck --strict`, with the source offline.
[Exact receipt](../../research/exchange/GIT_DENSE_TOOLCHAIN.json).
Reproduce with `scripts/git-large-blob-holdout.sh`, passing the two pieces
of the same toolchain tar used by the S3 holdout and the selected algorithm.

### Direct grouped Git metadata

Add `--group-metadata` to write Trees and Commits directly into the
existing native metadata-group format. It works by itself or with
`--compact-blobs`. The new repository stays private until the group
index and full retained history verify. Small histories keep loose
metadata. One group holds up to 65,536 records and keeps the existing
schema 18 layout. Larger selected histories can use several disjoint,
independently checked groups under schema 19. The total spool budget
still applies; records outside it stay loose. Annotations, Git IDs
and native logical IDs are unchanged. A schema 18 reader refuses a
multi-group repository instead of treating packed objects as absent.

Reproduce the exact physical layout comparison with
`RAVEL_INCLUDE_GROUPED=1 bash scripts/git-compact-import-holdout.sh RAVEL
GIT_REPOSITORY REVISION SCRATCH`. The comparison checks actual allocated
bytes, exact native tip, complete ordered Git ancestry and strict Git
fsck.

The [paired layouts](../../research/exchange/GIT_GROUPED_IMPORT_REAL.jsonl)
reduced the compact-Blob baseline from 42.00 to 28.22 MB for Ravel
(4,316 to 5 physical files) and from 3.74 to 1.40 MB for QOI.
Both passed exact offline-capable reverse export checks. These are
physical allocation comparisons, not an import throughput claim.

### Large Blobs in local outbound handoffs

The inbound `git bridge-fetch --large-blob-budget BYTES` streams
oversized objects from approved local Git. An optional `--decoded-byte-budget`
independently bounds newly translated Git bytes and can widen the default
scratch byte admission for `--plan`. Boundary reuse does not waive the
explicit large-Blob budget on retained history. A rejected operation
does not move the tracking ref or alter the active working tree.
The [Ravel SHA-256 and QOI SHA-1 holdouts](../../research/vcs/GIT_BRIDGE_INBOUND_LARGE_RAVEL_QOI.json)
retained the exact 72 MiB input after a later Git commit removed it.
Both matched the historical bytes with the sender offline.

For an approved reftable source add `git bridge-fetch --reftable`.
Ravel reads just the exact named branch through trusted local Git,
rechecks its administrative identity and ref before committing, and never
edits the Git store. Other branches and tags are not included.
The [real Ravel and QOI reftable bridge](../../research/vcs/GIT_BRIDGE_REFTABLE_RAVEL_QOI.json)
advanced both tracking refs after earlier exact imports, refused stale
pins, and recreated independent reftables with identical tips and strict
Git fsck after the sender went offline.

`ravel git bridge-push ... --large-blob-budget BYTES` admits the aggregate
decoded size of large Blobs in the entire proposed branch closure. It
keeps the exact native-tip and expected Git-ref guards. Oversized Blobs
are verified before object installation, streamed to the bare Git store,
and verified there using unfiltered [Git object reads](https://git-scm.com/docs/git-cat-file).
A preview writes no Git destination objects. Existing packed bodies must
still verify. Native Windows outbound publication is unchanged; use an
explicit fresh bare export there.

In the [LLVM holdout](../../research/exchange/GIT_BRIDGE_LARGE_LLVM.json),
the actual Rust 1.85.1 LLVM shared library (154,167,488 bytes) was
transferred with the Git sender offline. Independent Git returned the
exact bytes and passed strict fsck. A rerun after packing the receiver
found the exact same tip and installed nothing. Reproduce with
`scripts/git-bridge-large-holdout.sh RAVEL PAYLOAD SCRATCH sha256`.

### Full QEMU branch at release-build scale

The exact QEMU v2.10.0 tip
`1ab5eb4efb91a3d4569b0df6e824cc08ab4bd8ec` round-tripped all 55,397
Commits reachable from the selected branch and 327,331 Git objects.
Optimized Ravel `1e45e69` imported with compact Blobs, grouped metadata
and explicit historical Git preservation. Native deep verification
passed. With the original Git source detached from the workflow, the
bare re-export reproduced every ordered parent and passed independent
strict Git fsck. No working tree was materialized.

The native pool occupied 2.50 GB allocated, including directories.
The run retained 2,015 embedded merge tags, 35 signed Commits and 18
otherwise valid Windows device-name occurrences as history only. The
first group stored 65,536 metadata objects; remaining metadata stayed
loose. Earlier debug attempts that did not publish a complete repo are
not equivalent size or timing baselines.
[Exact receipt](../../research/exchange/GIT_QEMU_V210_EXACT.json).
Reproduce with `bash scripts/git-scale-exact-roundtrip.sh RAVEL QEMU_GIT
EXACT_TIP NEW_SCRATCH --compact-blobs --group-metadata`.

In the [QOI capture check](../../research/exchange/GIT_CAPTURED_REF_SET_QOI.json),
the Ravel manifest matched independent Git for all three selected
branches. After removing the source refs, import and offline reverse
export preserved all 383 Commits. Reproduce with the ref-set holdout's
`--ravel-capture` option.

With the multi-group reader, the same QEMU native tip used three metadata
groups covering all 195,823 Trees and Commits. The file inventory fell
from 130,423 to 138, and pool allocation from 2.50 to 2.14 GB.
[Paired exact receipts](../../research/storage/MULTIGROUP_QEMU.json). An older
schema 18 executable explicitly refused the new destination.

The [nested recovery fixture](../../research/exchange/GIT_BOUND_NESTED_HOLDOUT.json)
composed pinned QOI and zlib snapshots offline. Independent Git checks
matched all 270 donor files and executable bits. The incomplete donor
map left no destination. Reproduce with `scripts/git-nested-bound-holdout.sh`.

### Stream a fresh bare Git pack

For wide histories use `ravel git export --packed --into NEW.git`, with
`--algorithm sha256` when preserving a SHA-256 history. This creates a
[standard indexed Git pack](https://git-scm.com/docs/gitformat-pack), not
a new Ravel format. It streams complete entries without deltas or a
loose-object staging tree. Every generated entry's header and CRC are
rechecked sequentially before the pack checksum and index are written.
A fresh object database checks that every translated ID is indexed before
publishing the exact refs. The pack body need not be memory-mapped for
that check. Existing Blob admission, output durability, and ref rules remain.

Ordinary export is unchanged. Direct packs avoid staging one file per Git
object. Git's [delta repack](https://git-scm.com/docs/git-pack-objects)
can still use less retained disk, at the cost of a second pass. Independent
Git comparisons check exact ordered parent rows, counts, and strict fsck;
run `scripts/git-packed-export-holdout.py` for matched local comparisons.

On [real SHA-256 Ravel and SHA-1 QOI histories](../../research/exchange/GIT_PACKED_EXPORT_MEDIUM.jsonl),
every representation retained the exact tip, ordered parent rows, and
object count. On Ravel, direct packing used 18 files instead of 8,165
and 34.6 MB instead of 57.9 MB. Git's delta repack retained only
3.7 MB on the same inputs, but still started from the loose tree.
The [durable reftable fixture](../../research/exchange/GIT_PACKED_REFTABLE_REAL.json)
also reimported to the identical native tip.

The [QEMU v2.10 holdout](../../research/exchange/GIT_PACKED_EXPORT_QEMU.jsonl)
kept all 327,331 Git objects and identical parent order, and passed
independent strict Git verification. The bounded pack used 18 files and
2.31 GB allocated, versus 327,347 files and 3.23 GB for loose export.
Replacing the first packed prototype's mapped readback reduced peak
export RSS from 2.17 GiB to 113 MiB in these single-run observations;
the ordinary loose control used 100 MiB. The runs shared a development
machine, so wall times are not a general throughput claim.


For the smallest *retained* Git archive, choose delta recompression.
The QEMU loose-then-Git control retained 118.6 MB, versus the direct
no-delta pack's 2.31 GB. Do not assume a plain repack will recompress
an existing direct pack. In the [two-history repack comparison](../../research/exchange/GIT_PACKED_REPACK_REAL.jsonl),
plain repack largely retained the direct representation. On a disposable
bare export, [`git repack -adF`](https://git-scm.com/docs/git-repack)
recomputed that representation: the Ravel packed-first and loose-first
arms both finished near 3.7 MB with exact Git verification. Direct export
lets that workflow avoid the initial loose-file tree.

### Import and export wide ref inventories

`git import` and `git export` accept `--ref-budget COUNT` independently.
It counts discovered source refs for a Git store (even when a branch is
selected), or listed pins for a pinned manifest. Export counts the
native refs it will publish. Defaults remain 10,000. This is a separate
limit from object and payload admission. Large exports write bounded
ref batches only inside the private destination, then compare every
published name and object before exposing the directory.

The [independent Git checks](../../research/exchange/GIT_WIDE_REF_BUDGET.jsonl)
used full real QOI and ripgrep object histories with synthetic wide ref
inventories. The ripgrep case preserved 32,768 refs and 14,262 Git objects
in both files and reftable formats with a 512-descriptor export limit.
The original source was offline during reverse export. Independent
strict Git verification passed, while default and smaller budgets
left no destination.

## Restore Git LFS payloads from an offline store

`ravel git materialize-lfs REV --store /approved/lfs/objects --path asset.bin
--into NEW` exports explicitly selected files from the standard Git LFS
object layout. Repeat `--path` for additional files. The working output is
a fresh plain directory; Ravel's repository and reverse Git export retain
the original pointer bytes. No attributes, hooks, filters, or remote
transport run. Only canonical, unextended v1 pointers are supported for
materialization; all pointer files remain ordinary immutable history.

Before copying, Ravel charges the sum of selected output sizes, including
duplicate destinations. Set `--byte-budget` above the 2 GiB default only
when needed. Each actual file is streamed against its declared exact length
and SHA-256 before the whole directory is visible. This follows the
[Git LFS pointer and local storage layout](https://github.com/git-lfs/git-lfs/blob/main/docs/spec.md).

The [Git LFS 3.6.1 holdout](../../research/exchange/GIT_LFS_OFFLINE.jsonl)
used a real 76.9 MB Ravel executable and a separate small file. Both
payloads matched after the source Git repository was moved; one byte
below their combined budget refused without publishing a directory.
With the LFS donor also offline, reverse Git export retained the exact
Commit and original pointer, and independent strict fsck passed.

## Read recorded Git identities in either direction

Use `git map FULL_GIT_ID` to read the native ID recorded by a local
import or bridge. Use `git map-native [NATIVE_ID]` for the reverse view;
omit the ID to use the current native Commit. It lists only recorded
Git IDs, can show both SHA-1 and SHA-256 for the same native object, and
does not infer an ID from an export or add an index to the repository.

Both source stores were offline in the two-format fixture, and the
independent reverse Git exports passed strict fsck. The same query
matched the recorded v2.10 QEMU tip in its 327,462-object native
repository. Native-only history or a portable archive with no recorded
mapping returns no rows rather than inventing a source ID.

### Offline LFS across a Project

```sh
ravel --at PROJECT project workspace materialize-lfs FROZEN_VIEW \
  --select apps/client/media/logo.bin --select datasets/model/weights.bin \
  --store APPROVED_LFS_OBJECTS --byte-budget 1073741824 --into FRESH_OUTPUT
```

The named view supplies an exact published Snapshot. Every selected path
must be a canonical pointer at that component's pinned Commit and Tree.
One logical byte budget covers all owners, including duplicate copies in
the output. The approved store can contain payloads from several Git
repositories. Unselected owners need not be present. A bad pin, incorrect
payload or insufficient budget leaves no destination; no Git hooks, LFS
filter, current component checkout, or network is used. This projection
does not alter native objects or confer Run or publication authority.

[Git LFS holdout](../../../../../../scripts/git-lfs-project-holdout.sh): two
independent native owners contributed 76,886,141 verified bytes with
both original Git repositories and a third native owner offline. The
exact pin and bytes matched after retrying a corrupt donor; the budget
one byte short refused. Both reverse Git exports passed strict fsck
after the donor was moved offline.

### Change one independent Gitlink pin natively

```sh
ravel branch review --from @
ravel git repin-link components/vendor/qoi --branch review \
  --expect-native OLD_NATIVE_COMMIT --expect-link OLD_GIT_COMMIT \
  --donor APPROVED_LOCAL_GIT --commit EXACT_NEW_GIT_COMMIT \
  -m "Update the QOI pin" --author-name NAME --author-email EMAIL
```

This creates a native Commit changing only an existing typed Gitlink.
The inactive branch and previous link must match the exact expectations;
the donor must contain the exact new Commit in the same object format.
No donor ref, worktree, staged entry, or active native branch is changed.
This checks the donor Commit's identity, not its trust, ancestry or
complete source availability. For bytes, use explicit bound
`git materialize branch:review`; no submodule is fetched automatically.
Same-format reverse export restores the resulting mode-160000 Gitlink
and unchanged parent, even with the donor offline.

[Real QOI holdout](../../../../../../scripts/git-native-repin-holdout.sh) checked
the exact header from the new QOI pin and strict offline Git fsck.
Native CLI tests covered SHA-1 and SHA-256, stale pins, an object of the
wrong kind, an ordinary file, and dirty/staged native work.

### Explicitly admit wider typed graphs

```sh
ravel git import SOURCE --object-budget 1200000 --compact-blobs --into NATIVE
ravel --at NATIVE verify --deep --object-budget 1200000
ravel --at NATIVE git export --object-budget 1200000 --packed --into BARE
```

Import translation, deep native verification and export accept an
explicit typed object count and pending work bound. The existing
one-million default is unchanged. Verification can independently
apply the budget to one selected revision or tree. A wider setting
does not relax object integrity, sizes, native tree depth, ref limits,
retained-root limits or Git administrative-path admission. Prefer a
packed Git source/receiver for very large inventories. Other operations
retain their own budgets. This is explicit memory/work admission, not
an unlimited import or a change to object identities or formats.

The [million-object receipt](../../research/exchange/GIT_MILLION_OBJECT_ROUNDTRIP.json)
combines real QOI history with 1,001,000 generated distinct Blobs. The
native pool verified 1,002,915 typed objects, including 219 preserved
signed Git Commits. The default verifier refused, while widened packed
reverse export preserved the exact upstream tip and parent and passed
strict Git fsck with the Git sender offline. This is a capacity proof:
the full debug export took about ten minutes on the qualified host.

Add `--progress` to `git import` or `git export` for newline-delimited
JSON on stderr. Translation counts are emitted every 16,384 mapped
objects; independent verification, sealing, materialization (when
requested) and publication have distinct phases. The ordinary stdout
report is unchanged. A denied or interrupted operation does not emit a
published event.

### Check a wide migration without keeping either repository

```sh
ravel git check SOURCE --branch main --scratch DIRECTORY --packed \
  --object-budget 120000 --decoded-byte-budget 1073741824 \
  --preserve-signed --preserve-gitlinks
```

The disposable check translates into a native repository, deeply verifies
it, then reverse-exports and compares exact Git refs. Packed mode uses
verified native packs and one indexed Git pack in scratch. The check
still deletes only its own scratch workspace and leaves the input refs
alone. Defaults remain 65,536 objects and 512 MiB of decoded source.
The explicit compatibility flags do not acquire donors or evaluate
signature trust. Oversized Blobs still need their separate streaming
budget.

On actual Ravel SHA-256 and QOI SHA-1 histories, the disposable packed
check preserved all selected refs across 9,488 and 934 objects,
respectively. Scratch was empty afterward. Independent fixtures also
covered typed Gitlinks and annotated non-Commit targets without a donor.

### Rehearse the reviewed selection even when the original remote is gone

```sh
ravel git check PARTIAL --ref-set reviewed.json --missing-from LOCAL_DONOR \
  --packed --scratch DIRECTORY --preserve-signed --preserve-gitlinks
ravel git check TABLE --reftable --packed --scratch DIRECTORY
```

A captured ref set selects exact IDs even if the source branch has moved.
Supply local donors explicitly; `--local-partial` uses the source's currently
advertised refs when no manifest is given. No promisor fetch is attempted.
The graph, decoded bytes and reference counts remain separately bounded
across the selected source and donors; the reverse archive preserves
logical refs, not the input's physical ref layout. No destination remains.
`--preserve-device-names` is history-only and does not materialize files.

The [Git partial-clone design](https://git-scm.com/docs/partial-clone)
normally permits a promisor fetch. Ravel intentionally retains its offline
contract, including when a shallow boundary also omits Commit ancestors.

On [QOI SHA-1](../../research/exchange/GIT_OFFLINE_REHEARSAL_QOI.json)
and [Ravel SHA-256](../../research/exchange/GIT_OFFLINE_REHEARSAL_RAVEL.json),
pinned rehearsals recovered 887 of 935 and 9,407 of 9,550 objects from local
donors after the configured origins were moved offline. Both preserved the
captured heads and tags after the active branches had moved. Rehearsals of
the same histories through Git reftable preserved all logical refs.

### Rehearse an exact detached worktree

```sh
ravel git check WORKTREE --linked-common COMMON --from-commit FULL_GIT_OID \
  --packed --scratch DIRECTORY --preserve-signed
```

Ravel checks both directions of the [Git worktree linkage](https://git-scm.com/docs/git-worktree)
against the approved common repository. A detached rehearsal requires the
observed, complete ID; it does not fall back to a common branch or a reflog.
The disposable Git result names that one Commit as `main`, without adding
unselected refs. For an attached linked worktree omit `--from-commit`;
`--branch` can assert which branch is attached. An ordinary complete object
store accepts `--from-commit` without a linked worktree.

Relocating the common repository and the relative worktree together
preserved both rehearsals: [QOI SHA-1](../../research/exchange/GIT_LINKED_REHEARSAL_QOI.json)
checked 921 objects and [Ravel SHA-256](../../research/exchange/GIT_LINKED_REHEARSAL_RAVEL.json)
checked 9,537. Each matched its direct immutable-Commit check, refused a
different full ID, left dirty source files unchanged and removed its
disposable state.

### Export link targets without filesystem links

`ravel materialize --literal-links --into NEW_DIR` writes each selected
symbolic link's stored target bytes to an ordinary file, like
[Git's `core.symlinks=false`](https://git-scm.com/docs/git-config#Documentation/git-config.txt-coresymlinks).
This is an explicit detached export, not a registered worktree or a
rewrite of the original Git modes. It creates no links and does not open
their targets. It can therefore export a dangling link as literal data
and does not need Windows symlink privileges. `--path` scopes a standalone
export. In `ravel git materialize --bind … --literal-links`, the same
rule applies inside each approved donor; exact Gitlink pins are still
checked and no implicit donor is used. Literal and safe-link modes are
mutually exclusive.

A [real ripgrep comparison](../../research/exchange/GIT_LITERAL_LINKS_RIPGREP.json)
matched all 231 regular output files against Git, including the
`HomebrewFormula` link target. Reverse Git export retained the original
Git history and passed strict fsck.

### Read selected files through Gitlink mounts

`ravel git materialize --path vendor/tools/file --bind vendor/tools=LOCAL_DONOR --into NEW_DIR`
exports exact literal paths, including paths through explicitly bound
nested Gitlinks. Bind each crossed mount by its full output path; an
unselected sibling needs no donor. A complete selected directory still
restores its complete contents. Partial donors validate the pinned Commit
and selected Tree route but do not read excluded file bodies. Their
reported native Tree is a projection, not the whole donor Tree.
Selection composes with both explicit literal links and qualified safe
link exports. No omitted paths are interpreted as file removals.

[Real ripgrep and QOI pins](../../research/exchange/GIT_SCOPED_GITLINKS_REAL.json)
verified 3,939 decoded donor bytes for a narrow export versus 3,351,641
for the whole ripgrep donor; an unselected QOI mount needed no donor.
Both selected files matched Git exactly. The precise budget succeeded
and one byte less left no output.

### Hydrate a selected LFS file inside an approved donor

Add `--lfs MOUNT/PATH=LOCAL_OBJECTS_DIRECTORY` to `ravel git materialize`
for each selected pointer to hydrate. Other files with the same pointer stay
as pointer files unless independently selected for hydration. The
`--lfs-byte-budget` bounds verified output separately from the Git donor's
decode budget. Ravel uses only explicitly provided local stores, not LFS
configuration, smudge filters or a network request. The
[Git LFS pointer spec](https://github.com/git-lfs/git-lfs/blob/main/docs/spec.md#the-pointer)
defines ordinary and empty pointers; the nonempty payload's exact size
and SHA-256 are checked, and the historical version marker is accepted
without rewriting it. Extended pointers that require transformations remain
unsupported.

A [ripgrep-derived local donor](../../research/exchange/GIT_BOUND_LFS_RIPGREP.json)
restored a 72 MiB asset after the superproject went offline, while decoding
1,520 bytes of Git donor data. Its identical sibling remained a pointer,
and an LFS budget one byte short left no output directory.

### Import an exact Commit from a shared clone

```sh
ravel git import-borrowed SHARED_CLONE --from-commit FULL_GIT_OID \
  --donor COMPLETE_LOCAL_DONOR --into NEW_RAVEL_REPOSITORY
```

A [shared Git clone](https://git-scm.com/docs/gitrepository-layout#Documentation/gitrepository-layout.txt-objectsinfoalternates)
can contain its own new Commit while borrowing older objects. Ravel
copies only ordinary records from the clone's primary object directory
into an isolated bare view. It does not follow the alternates file or
read the clone's advertised HEAD. The explicitly supplied independent
donor can fill missing objects by exact ID; it is not a source of refs.
Use `--primary-copy-budget` for stored bytes in the temporary primary view
and `--large-blob-budget` to admit wide selected objects. Neither enables
network fetches, alternate chains, or HTTP alternates.

The [QOI trials](../../research/exchange/GIT_BORROWED_QOI_ROUNDTRIP.json)
recovered 934 exact donor objects. The narrow case copied 1,106 primary
bytes and refused one byte less. The wide case recovered an exact 72 MiB
historical Blob after both original owners went offline and reverse
export passed strict Git fsck. Synthetic SHA-1 and SHA-256 fixtures also
retain the exact pinned Commit with an ignored, stale alternate hint.

To compare an exact shared-clone commit against a packed reverse export
without retaining a destination, run:

```sh
ravel git check SHARED_CLONE --from-commit FULL_GIT_OID \
  --borrowed-donor COMPLETE_LOCAL_DONOR --packed
```

Use `--decoded-byte-budget` on either command to bound the combined
logical Git data from the primary and explicit donor; it is independent
of both the temporary primary copy budget and the per-Blob allowance.
The [QOI rehearsal](../../research/exchange/GIT_BORROWED_QOI_REHEARSAL.json)
used 1,106 stored primary bytes, recovered 934 objects from the donor and
left no destination. The ordinary archive and import paths are unchanged.

Repeat `--donor` on import or `--borrowed-donor` on check when no
single local store contains the full closure. Unlike
[Git's dissociation workflow](https://git-scm.com/docs/git-clone#Documentation/git-clone.txt---dissociate),
this reads only named stores and never follows an alternates path. The
[split QOI holdout](../../research/exchange/GIT_BORROWED_MULTIPLE_QOI.json)
refused each donor alone, recovered 934 objects with both, and verified
the same checked commit with donor order reversed. The packed export
passed strict Git fsck after all three participating stores were offline.

### Check out validated symbolic links into a fresh native repository

On Linux and macOS, `git import --checkout --checkout-safe-links` creates
relative links to admitted files and directories in the exact imported
tree. It refuses a dangling or escaping target, a link through another
link, and an unqualified native type before publishing the worktree.
Status reads the literal link target, not the pointed-to bytes. Ordinary
checkout and in-place mutation policy are unchanged. Windows can use
the detached literal export instead (analogous to
[Git's `core.symlinks=false`](https://git-scm.com/docs/git-config#Documentation/git-config.txt-coresymlinks)).

The [ripgrep run](../../research/exchange/GIT_NATIVE_LINK_CHECKOUT_RIPGREP.json)
imported 2,381 commits, created the actual `HomebrewFormula -> pkg/brew`
directory link, and reported a clean Ravel checkout. Packed reverse
export recovered the exact Git tip and link and passed strict Git fsck.

A reviewed `--ref-set MANIFEST` can replace `--from-commit` in
`git import-borrowed` and in `git check --borrowed-donor …`.
The isolated reader uses the manifest's hash family and exact named
branches and tags, not the shared store's config or advertised refs.
The [QOI pinned-set run](../../research/exchange/GIT_BORROWED_REFSET_QOI.json)
preserved two branches and one annotated tag after both live names moved.
The packed rehearsal left no scratch checkout, and packed reverse export
matched all three pins with no extra refs. An annotated tag still needs
its original annotation name; this does not relabel a signed object.

### Exact Gitlink pins in an existing bridge

Pass `--preserve-gitlinks` to `git bridge-fetch` when newly translated
history contains submodule pins. Ravel records each typed pin without
opening the donor, following a URL, or materializing the submodule.
Existing exact tracking-ref and fast-forward checks still apply.
Outbound bridge push restores the exact pin in a same-format bare Git
repository. A busy or unsupported checkout is not changed.

Native tests use SHA-1 and SHA-256 and take the donors offline. The real
[Ripgrep and QOI holdout](../../research/exchange/GIT_BRIDGE_GITLINK_RIPGREP_QOI.json)
first translated 14,262 objects, then reused its confirmed tracking
boundary and advanced a QOI pin. The outgoing bare Git tip matched
exactly and passed `git fsck --strict`. Reproduce with
`scripts/git-bridge-gitlinks-holdout.sh`.

### Size admission for inbound Git bridges

`git bridge-fetch --object-budget N` explicitly admits the Git graph
walk and the resulting native closure. The same bound applies when
reusing the previously confirmed tip or confirming that a tracking
ref is unchanged; a small translated suffix is not a shortcut around
retained history verification. The preview's smaller default and the
separate decoded-input and oversized-Blob byte budgets are unchanged.

A checked receipt above the old one-million ceiling widens only the
existing receipt table, transactionally with the tracking ref and
Git mapping. Existing receipt keys and columns do not change. This
does not imply packed-only bridge writes; provision scratch space for
a large ordinary loose receiver.

The [wide QOI-history fixture](../../research/exchange/GIT_WIDE_INBOUND_BRIDGE_QOI.json)
published and reopened exactly 1,002,915 translated objects and preserved
219 original signed Commit witnesses. An explicit one-million-object
budget refused a repeat verification. The prior reader still opened
its existing separate tracking receipt. The initial transfer was not
repeated to recover the interrupted follow-up checks.

### Missing-only packed publication into an existing bare Git repository

`git bridge-push --packed` keeps the normal exact native source and Git
tracking-ref expectations. It stages undeltified Git pack frames, then
builds a [standard pack and index](https://git-scm.com/docs/gitformat-pack)
containing only the objects absent from the receiver. The pack payload
is durable before its index is exposed. Ravel reopens and verifies the
whole exact target closure, including earlier objects, before moving
the ref. The default loose path is unchanged.

Process cuts after the pack payload and after the completed pair both
leave the old Git ref unchanged. Retrying uses the existing physical
work and does not add another copy. This is not a claim about running
an aggressive external Git prune concurrently with publication.

[Three real holdouts](../../research/exchange/GIT_PACKED_BRIDGE_REAL.json)
matched both exact Git tips under strict fsck. After the successor,
allocated object bytes fell 49% on SHA-1 Ripgrep, 71% on SHA-1 QOI,
and 37% on SHA-256 Ravel. The successor packs had only 8, 3, and 21
missing objects respectively, equal to the loose writer's object counts.
These are allocation comparisons, not timing or general compression
claims. Reproduce with `scripts/git-packed-bridge-holdout.sh`.

### Compact incoming Blob storage on fenced receivers

`git bridge-fetch --packed` stages eligible new Blob bodies into additive
verified packs. It reuses a held Blob only after reading and checking its
exact native identity. A normal repository that has no packed-reader fence
refuses this mode rather than raising its reader floor in place. Existing
packed receivers and guarded pool members can use it, and a scratch plan can
preview it without touching the receiver. Separately streamed oversized
Blobs still use the checked loose path.

The tracking ref is installed only after the catalog and full native
history verify. A process cut after pack publication leaves the ref
unchanged; retry can verify the installed bytes without writing another
pack. The private spool does not require a persistent named staging file.

In the [matched wide QOI-history case](../../research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json),
the receiving pool used 202 MB allocated instead of 4.25 GB (95.2% less).
The exact 1,002,915-object native tip and 219 signed Commit witnesses
matched across layouts, and the compact receiver independently reopened
and verified deeply. This is one wide, small-object workload rather
than a general compression or timing claim. Reproduce the compact path
with `scripts/git-wide-compact-inbound-bridge-holdout.sh`.

### Offline updates from shallow and partial Git sources

`git bridge-fetch --missing-from PATH` accepts repeatable, explicit local
object donors. Donors only fill missing objects; the selected ref comes
from the primary repository. No promisor is contacted and no donor refs,
source configuration, or shallow markers are changed. A ref is published
only after its full history and the previous bridge boundary verify.

A depth-one, blob-filtered ripgrep clone with its promisor unavailable
recovered 14,201 of 14,262 objects from a local donor and preserved 982
signed commit envelopes. The packed Git round trip passed strict fsck.
[Receipt](../../research/exchange/GIT_OFFLINE_BRIDGE_RIPGREP.json) and
[reproducer](../../../../../../scripts/git-offline-bridge-holdout.sh).

### Review a native change in an existing Git checkout

An attached Git worktree can be a bridge source when its common store is
explicitly approved. Use `git bridge-fetch LINKED --linked-common COMMON
--branch BRANCH --expect-git GIT_COMMIT --into TRACKING`. Ravel
checks both worktree pointers and the attached branch before observing
the approved repository, and rechecks them at publication. It reads
committed objects only, never the linked working files or its index.
A different registered worktree is a different source for bridge
receipts even if it shares the same Git object store.

A local working Git repository can receive a review without exposing a
new Git branch or replacing writable files. Use `git bridge-push GIT_REPO
--review-ref NAME --from TRACKING --expect-native NATIVE_COMMIT
--expect-absent --packed`. Read it in Git with
`git log refs/ravel/review/NAME`. For a later fast-forward, replace
`--expect-absent` with `--expect-git OLD_GIT_COMMIT`. This is a
dedicated Git ref namespace, not a checked-out branch. Normal
`--branch` publication still requires a bare repository, and review
writes use the files ref store on Unix. See the
[Git repository layout](https://git-scm.com/docs/gitrepository-layout)
for shared refs and per-worktree control files.

The [ripgrep linked-source holdout](../../research/exchange/GIT_LINKED_BRIDGE_RIPGREP.json)
reused the prior exact tip, preserved the worktree controls, and
returned 14,265 Git objects under strict fsck. The
[QOI working-repository holdout](../../research/exchange/GIT_WORKING_REVIEW_QOI.json)
published exactly three new packed objects on its fast-forward, while both
Git checkouts kept their HEAD, index and local bytes unchanged.

### Incremental bridge from a shared Git clone

A Git clone created with `--shared` or `--reference` can advance an
existing bridge with `--borrowed-primary-budget BYTES --missing-from
APPROVED_GIT_REPO`. The budget counts the source's stored primary
record bytes copied into a private object store. The bridge observes
one exact original files ref independently, supports both ordinary
and explicitly linked source worktrees, and uses only the approved
donors for absent objects. A pull can't choose a different source
branch through a donor or follow the repository's alternate hint.

The [ripgrep trial](../../research/exchange/GIT_BORROWED_BRIDGE_RIPGREP.jsonl)
copied 2,299 stored primary bytes per initial source, recovered 14,262
donor objects, then fast-forwarded an exact native boundary with the
configured alternate unavailable. Both ordinary and linked sources
returned 14,268 strict-checked Git objects. Separately, the
[linked-submodule review trial](../../research/exchange/GIT_LINKED_REVIEW_GITLINK_RIPGREP_QOI.json)
carried a real QOI Gitlink from a linked ripgrep worktree into a review
ref in another working Git repository, with an exact 14,269-object return.

### Linked Git worktrees backed by reftable

`git bridge-fetch LINKED --linked-common COMMON --reftable` verifies both
worktree pointers, then reads the attached branch from the linked
administrative reftable. A physical HEAD stub is not a ref or source
authority. Both the worktree binding and the logical HEAD are rechecked
around selected common-ref capture; per-worktree config overrides
are not implicitly loaded.

The [real QOI round trip](../../research/exchange/GIT_LINKED_REFTABLE_QOI.json)
fast-forwarded a linked source without touching its index, pointer
or reftable records, and returned 937 verified objects to an
independent bare reftable repository. Ordinary files-ref worktrees
remain covered. SHA-1 and SHA-256 bridge tests refuse a detached
logical HEAD, even though the physical stub is the same.

`git import LINKED --linked-common COMMON --reftable --into NEW`
adopts the attached branch only. Add `--branch NAME` to require that
branch. To adopt a detached worktree, add `--from-commit FULL_GIT_ID`
instead; it must match the logical detached HEAD before and after the
import. Only its reachable history becomes native `main`. An unpinned
detached worktree, mismatched branch or Commit, or wrong common directory
is refused. With `--checkout`, files come from the committed tree, not
the linked checkout or its index. The source remains read-only.
See [real detached SHA-1 and SHA-256 receipts](../../research/exchange/GIT_LINKED_REFTABLE_IMPORT.jsonl)
and `scripts/git-linked-reftable-import-holdout.py`.

Use `git check LINKED --linked-common COMMON --reftable` with the same
selector and any needed metadata-preservation flags to rehearse exact
adoption in disposable scratch. Both attached and explicitly pinned
detached reports perform a checked same-algorithm reverse export and leave
no destination behind. Add `--packed` to avoid loose Blob staging.

Native symbolic links can also be [authored directly on an inactive branch](../vcs/NATIVE_LINK_RECORD.md)
without a Git sender. The original Git ancestry and the new link's exact
target are preserved by fresh bare export. This is not in-place native
checkout or staging of symbolic links.

### Add, move forward, and remove submodule pins atomically

Use `ravel git edit-gitlinks PLAN.json --branch review --expect-native COMMIT -m "Update dependencies"`
to make one typed Commit on an inactive branch. A schema-1 plan has one
Git object algorithm and a list of exact edits:

```json
{
  "schema": 1,
  "algorithm": "sha1",
  "edits": [
    {"op": "add", "path": "vendor/new", "new": "NEW_GIT_COMMIT", "donor": "./new.git"},
    {"op": "repin", "path": "vendor/existing", "expect": "OLD_GIT_COMMIT",
     "new": "NEW_GIT_COMMIT", "donor": "./existing.git"},
    {"op": "remove", "path": "vendor/retired", "expect": "OLD_GIT_COMMIT"}
  ]
}
```

Use full canonical Git Commit IDs, not the placeholders. Each added or
revised pin must name an immutable valid Commit in the supplied local
donor. Relative donor paths resolve from the plan. Existing expected pins
must match. No file or directory is overwritten to create a Gitlink;
overlapping, portability-alias and Git control-file paths refuse. The checked graph and
exact inactive-branch compare-and-set control publication of the whole
batch. The current branch, index and working files stay as they were.

This command never fetches Git or checks out donor worktrees. Without
an explicit configuration edit, it leaves `.gitmodules` unchanged.
[Git distinguishes the tree pin and checkout configuration](https://git-scm.com/docs/gitsubmodules). Native selective export
can bind a donor explicitly, and fresh same-algorithm Git export
preserves the exact links and removal history without the donor.
The one-link `git repin-link` command is unchanged.

In the [real ripgrep/QOI holdout](../../research/exchange/GITLINK_BATCH_RIPGREP_QOI.json)
a QOI pin was added, updated and removed from different paths in the
same independently verified review history. The original ripgrep tip and
old Gitlinks were retained, dirty donor bytes were ignored, and Git
strictly verified the 1,434-object export with the donor offline.
Reproduce with `scripts/gitlink-batch-real-holdout.py`.


Committed `ravel diff --from BEFORE --to AFTER` reports a Gitlink's exact
old and new Git object algorithm and Commit ID instead of presenting its
pointer bytes as text or an opaque binary change. The same applies to
composed file comparisons, and exact moves keep both path endpoints.
The no-body `--name-only` command is unchanged. No donor is contacted.
Re-run the real holdout with `--check-diff` to compare all three changes.

#### Include exact submodule configuration in the same commit

An optional top-level `gitmodules` record can add, replace, or remove
the ordinary config file in the same atomic edit. To replace it, include
`"gitmodules": {"op": "replace", "expect": "OLD_NATIVE_BLOB", "file": "new.gitmodules"}`
in the plan. Use `git gitlinks branch:review --with-config` to get the
exact old Blob ID without switching branches. `add` requires the file to
be absent; `remove` takes only the old Blob and requires no remaining
Gitlinks. A plan with only a config change is also allowed.

Paths in the supplied Git config must match the exact resulting Gitlink
paths one-to-one. Ravel parses literal submodule sections without
resolving includes, executing update commands or following URLs, and
commits the original config bytes, including comments. Git retains both
historical config revisions and the pin changes in a fresh export.

The [combined ripgrep/QOI holdout](../../research/exchange/GITMODULES_RIPGREP_QOI.json)
preserved both literal config revisions and all exact pin changes in a
1,436-object strict Git round trip with the donor offline. To check
config and typed diffs together, run the holdout with
`--with-config --check-diff`.

Use [Gitlink development Runs](../ci/GITLINK_DEVELOPMENT.md) to compile
against explicitly pinned donors without a working Git checkout. Their
outputs are local development evidence, not release approval.
