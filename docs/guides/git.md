# Git interoperability

Ravel stores native history rather than using Git as its repository
database. The local Git adapter converts selected Git objects into native
objects, retaining mappings and metadata needed for supported exact reverse
exports. Git branch names and Git object IDs are useful for migration
selection, but the resulting native IDs are not the original Git IDs.
Choose an import that matches the evidence you need: an exact migration
test, an editable working tree, an offline reconstruction, or a local
handoff between two repositories that remain independently managed.

## Rehearse before switching over

Use a local source and two new destinations. The source can be an ordinary
checkout or a bare repository. The exact check creates disposable
repositories rather than installing a new named destination:

```sh
ravel git inspect /path/to/git-repo --branch main
ravel git check /path/to/git-repo --branch main
ravel git import /path/to/git-repo --branch main --into native
ravel --at native verify --deep
ravel --at native git export --into git-again --packed
git -C git-again fsck --full --strict
```

Check the source's object format using Git if you do not already know it.
Export with `--algorithm sha256` when the recipient needs SHA-256.
An exact same-format round-trip can reproduce Git object identities for
supported history. A format-changing export is not supposed to preserve
the old Git IDs. For an independent check in a same-format test, compare
the selected ref, ordered parent list, and file modes in addition to
running Git's verification. `git map` and `git map-native` report
recorded translations; they are not a general lookup of every possible
object in an unrelated Git store.

Import by an exact Git Commit with `--from-commit` when an operator has
already reviewed that revision and you want the same input even if the
source branch advances. Importing just a named branch excludes other
heads and tags. To preserve a reviewed subset of heads and tags, use
`git capture-ref-set` and review its exact mapping before passing it
to `git import --ref-set`. A ref-set receipt is not the same as selecting
a prefix whose membership can change later. Combining a precise
selection with explicit ref and object budgets avoids assuming every
branch in a wide repository is relevant.

Ordinary local object reading does not invoke source hooks or follow
remote URLs. Explicit reftable access and some large-Blob staging and
inspection paths use a trusted local Git executable. Those are distinct
capabilities; do not assume ordinary files-ref support also proves
reftable or linked-worktree support on that host.

## Adopt one branch from local Git bundles

When someone sends a standalone Git bundle rather than a repository,
choose the advertised branch and obtain its expected full Git Commit
ID independently. Ravel imports that exact branch ancestry into a fresh
repository on native `main`:

```sh
ravel git import-bundle handed-off.bundle --branch main --expect-git GIT_COMMIT \
  --into native-from-bundle
ravel --at native-from-bundle verify --deep
```

This command uses trusted local Git only to admit the
[standard Git bundle container](https://git-scm.com/docs/gitformat-bundle)
and install its pack into a disposable repository. The usual native
adapter verifies and imports the pinned ancestry. It does not clone
from a URL, install the bundle's Git refs into another repository, or
read donor configuration. It accepts complete SHA-1 or SHA-256 bundles
in the supported wire formats. For an incremental bundle, provide its
earlier capsules in oldest-first order:

```sh
ravel git import-bundle newest.bundle --base-bundle complete-base.bundle \
  --base-bundle prior-increment.bundle --branch main --expect-git GIT_COMMIT \
  --into native-from-increments
```

To preserve several branch names and annotated tags, obtain a reviewed
ref-set receipt separately from the transmitted bundle:

```sh
ravel git capture-ref-set /path/to/sender --head main \
  --branch maintenance --tag release-1 > reviewed-refs.json
ravel git import-bundle latest.bundle --base-bundle baseline.bundle \
  --ref-set reviewed-refs.json --into native-history
ravel --at native-history verify --deep
```

The final capsule must advertise every selected branch and tag at the
reviewed full object ID. It may advertise more refs; those refs do not
enter the restore. The reviewed head is the active native branch.
Reviewed tags of a file, Tree, or another tag retain their exact object
targets; only the active branch supplies a checkout. The
[wide-ref holdout](../internal/development/planning/research/exchange/WIDE_OFFLINE_BUNDLE_REF_SET.json)
recovered 2,048 selected branches from Ravel's SHA-256 history and 512
from QOI's SHA-1 history. Both annotated tags and all selected ref
targets matched Git exactly with the cloned sender offline.
The base bundles provide exact prerequisite objects, not branch or tag
choices. An incomplete chain, wrong hash format, or filtered bundle is
refused. Neither the sender nor its configured Git remote needs to be
available. In the [offline bundle trial](../internal/development/planning/research/exchange/INCREMENTAL_GIT_BUNDLE_CHAINS.json),
Ravel recovered all 2,381 ripgrep Commits and all 936 Commits from the
selected Ravel history, then exported the same ordered ancestry for
independent Git verification. The final increment was 30,645 bytes for
ripgrep and 96,600 bytes for Ravel. These are the bytes of the last
handoff, not the size of a complete recovery set.

`--bundle-byte-budget` covers the combined measured stored container
bytes (512 MiB by default); `--object-budget` bounds admitted pack
records and native graph work. These are not a prediction of every
memory use of Git's independent pack indexing. For a deliberately
oversized ordinary Blob also review the separate
`--large-blob-budget`. Make a fresh checkout only if desired.
The [QOI and Ravel round-trip receipt](../internal/development/planning/research/exchange/EXACT_OFFLINE_GIT_BUNDLE.json)
checked the exact ordered histories and strict Git verification after
the bundle and provisioner were taken offline.

## Preserve history and decide whether to check it out

By default, importing history does not promise that every representable
Git tree can be safely written as an editable native filesystem tree.
Add `--checkout` for a supported working tree. The checkout is prepared
and verified with the repository before the final new directory is
published. A checkout failure does not imply that an otherwise valid
history cannot be transported without the checkout option.

Ordinary import and disposable checking on Linux, macOS and Windows
retain supported signature and merge-tag bytes, supported legacy message
encodings, and exact submodule pins. A pin does not include the
submodule's working files. The importer never reads its URL or fetches
its Commit on your behalf. Use `--strict-metadata` to reject these records
instead of preserving them. `git inspect` checks ordinary migration metadata;
`--summarize-blockers` inventories the narrower metadata profile without
preservation. Neither inspection verifies a signer's trust.

A Git Tree can contain names such as `Notes.txt` and `notes.txt` that
are distinct in history but collide on some filesystems. Fresh native
import and bare reverse export preserve both spellings. A clean selected
tip can still be checked out even if an older tree contains those names.
An active checkout still rejects a tree with a portable name collision.

To recover one exact historical spelling without creating a checkout:

```sh
ravel --at native materialize history --exact-case --path Notes.txt --into recovered
```

This is a fresh ordinary-file export, not an in-place operation. Add
only the paths you need. When a whole selection contains both names, a
destination filesystem that cannot hold both refuses the export without
leaving a visible partial result. Link creation and nonportable device
names still have their separate boundaries.

Use the other preservation options deliberately:

| Option | Intent | Boundary |
| --- | --- | --- |
| `--preserve-signed` | Explicitly retain supported signed Git commits and tags for exact same-format export, the ordinary behavior on supported hosts | Does not verify the signer's key or let newly written metadata reuse the signature |
| `--preserve-encoding` | Explicitly carry supported legacy encoding declarations and exact message bodies, the ordinary behavior on supported hosts | Does not transcode an old message into the native platform's preferred encoding |
| `--preserve-object-tags` | Keep annotated tags that designate other object kinds or Tags | Not every tag denotes a checkoutable commit |
| `--preserve-gitlinks` | Explicitly keep Gitlink mode and each pinned Git object ID, the ordinary behavior on supported hosts | Does not fetch submodules or make an unbound Gitlink checkoutable |
| `--preserve-device-names` | Retain otherwise nonportable Windows device basenames in bare Git history | Never creates those names as working files |

On Linux, macOS, and Windows, add `--checkout-safe-links` to `--checkout`
for a freshly imported tree with checked symbolic links. Windows must
permit native link creation for the process. The same pair of options
works for a reviewed Git bundle or an explicitly approved borrowed
object store. The [ripgrep holdout](../internal/development/planning/research/exchange/GIT_OFFLINE_CHECKED_CHECKOUT_RIPGREP.json)
verified a physical directory link and a reviewed tag of an ordinary
file, then exported both unchanged. A link must name an ordinary in-tree
resolution under the exact exported selection. A target
missing from the exported selection, an unsupported chain, or a path
outside its allowed tree is refused instead of being rewritten. For
portable inspection on a host that cannot represent the link, use
`materialize --literal-links` in a fresh destination. It stores the
target text in an ordinary file, which intentionally has different
filesystem semantics from a link.

For a detached export on Windows,
`materialize --safe-links` and the corresponding
`git materialize --safe-links` export with explicitly supplied
Gitlink donors can preserve checked file and directory links when
the OS permits creating them. A relative target must resolve inside
the selected output and cannot cross to a different Gitlink owner.
If the host refuses creation, use a fresh `--literal-links` export
instead. Neither detached option changes a registered checkout.

Native `status` and `diff` observe the link's stored target without
opening the target file and distinguish a changed link from an ordinary
file containing the same text. On Linux and macOS, supported native
branch switches journal link creation, removal, and retargeting.
Eligible ordinary merges, cherry-picks, rebases, and content reversals
also use checked link transitions. They do not overwrite later edits
during recovery. Replays do not acquire wider file/directory topology
support just because a link is supported. Windows does not support
these in-place link transitions. A Project on a host with
checked links can materialize them only within the component's own
tree; another Project mount does not make an otherwise missing target
available.

## Bring your own approved offline objects

Do not use a shallow or blobless checkout as a stand-in for a complete
history without understanding what is missing. There are separate ways
to nominate trusted local stores:

- Use `--local-partial` and repeat `--missing-from PATH` for approved
  offline donors that together contain the required exact objects.
  The importer does not fetch from the configured origin. For rehearsal,
  `git check` supports the same offline partial selection.
- Use `--complete-donor PATH` for an explicit full offline store when
  reconstructing a shallow branch. The restored ancestry must match
  the expected history, not a guessed branch tip on the donor.
- Use `git import-borrowed` when importing from a shared local Git clone.
  It requires separately named trusted donors rather than following
  source-controlled alternate paths automatically.
- Use `--linked-common PATH` for a linked worktree whose common Git
  store you explicitly approve. A detached linked worktree also
  requires the exact `--from-commit` input for ordinary import.
- Use `--reftable` for supported exact local reftable selection.
  Group it with an expected branch or reviewed ref-set if membership
  matters; do not treat a checkout stub as the repository's logical HEAD.

Keep a log of the source format, exact selected refs, and which donors
were approved. If a needed object is still missing, add the right donor
or reject the migration. A build of only the currently visible files
is not a backup of the missing history.

Ordinary import can stream loose Git Blobs and self-contained pack
entries above 64 MiB without invoking Git. The default oversized-Blob
allowance is 512 MiB in aggregate. The reader checks the complete
compressed record and its exact Git identity. For packs it also checks
the index and compressed entry boundaries, including the CRC when
present. For bounded same-pack offset and reference deltas, it reconstructs
and verifies each intermediate Blob on private scratch storage rather than
allocating a buffer the size of the reconstructed file.

Pack layouts outside the native reader's admission, including delta
bases not available within that pack, still require
`--large-blob-budget` and a trusted local Git executable. The option can
raise the aggregate allowance without changing unrelated decoded-byte,
ref or object limits. Bare export streams oversized native Blobs without
calling Git; choose the matching `--algorithm` for an exact reverse
migration.

Ordinary imports start loose and use compact Blob packs and grouped history
metadata as the graph grows. Pass `--loose` to retain the original
layout, or select `--compact-blobs` or `--group-metadata` explicitly
when testing one representation. These choices do not rewrite native
history IDs. For a large bare export, the same hosts choose an indexed Git
pack using the verified graph size. Small exports stay loose. Use
`git export --loose` to keep loose objects or `--packed` to request an
indexed pack even for a small graph. Packs written directly by Ravel do
not contain Git deltas. Add `--durable` if the freshly exported payload
files need explicit flushing before publication.

Ordinary wide exports keep Git's files ref backend but combine portable
branch and tag names into one standard
[`packed-refs` file](https://git-scm.com/docs/gitrepository-layout).
The active branch remains a symbolic `HEAD`. The object pack is a
separate decision; moving a ref into this file does not change its target.
A requested `--loose` output retains one file per ref, and `--reftable`
still selects the independent ref backend. Ravel checks all exported
names and their translated IDs before publishing the bare repository.
In the [wide-ref comparison](../internal/development/planning/research/exchange/GIT_PACKED_REFS_HOLDOUT.json),
32,768 refs over a real QOI history occupied one 2.42 MB ref file
instead of 134.22 MB of loose files. The final implementation's median
whole-export time was 2.05 s versus 9.19 s across four matched pairs.
The 64-ref control retained the original layout and comparable time.
Git independently read every ref, resolved the annotated tag, and
verified the exported object graph.

## Build from explicitly hydrated Git LFS inputs

Ravel preserves the committed Git LFS pointer rather than substituting
the payload into native history. A development Run can hydrate named
ordinary files from an approved local Git LFS object directory:

```sh
ravel pipeline run-lfs pipeline.toml --from "$commit" --trusted-host \
  --lfs-objects /path/to/git/lfs/objects --hydrate assets/model.bin
```

Here `$commit` is the full native Commit ID. Repeat `--hydrate` for
additional paths and set `--lfs-byte-budget` for the aggregate logical
size when necessary. The Run verifies the selected payloads against
their pointers before launching, including when two files name the
same payload. Unselected files retain their pointers. The registered
checkout and Commit remain unchanged. Ravel does not run a Git filter
or fetch from a remote to make this work.

For a Project, use the exact published Snapshot and name the component
that contains the pipeline. The hydration paths are relative to the
composed mount tree, so they can refer to a different repository.

```sh
ravel pipeline run-lfs pipeline.toml --snapshot "$snapshot" --component app \
  --lfs-objects /path/to/git/lfs/objects --hydrate deps/assets/model.bin \
  --trusted-host
```

This does not update any component ref or the Project Snapshot. The
[two-repository qualification](../internal/development/planning/research/ci/PROJECT_LFS_DEVELOPMENT_RUN_QOI_RAVEL.json)
verified a 138 MB payload with real Git LFS and preserved the same
unselected pointer verbatim.

The operators and tools still have trusted-host authority, not a
sandbox. The Run records the exact hydration as development evidence
and cannot approve a protected update. The [Git LFS specification](https://github.com/git-lfs/git-lfs/blob/main/docs/spec.md)
describes the pointer records and local object layout.

## Treat independent dependencies as pins

Use `git gitlinks REVISION` to inspect retained submodule pins. Supply
explicit donors to `git materialize` for a fresh composed export of
those trees. The donor has to provide the named Git commit, not merely
a similarly named branch. Nested submodule assembly likewise uses
explicit bindings and does not discover or follow source URLs. Review
the command's current help to specify each exact mounted dependency.
If only one supported scope is requested, a scoped projection can read
far less history than reconstructing an entire donor repository.

LFS content is separate from the history that stores its pointer.
`git materialize-lfs` and `project workspace materialize-lfs` read
selected payloads from an explicitly supplied local store and apply the
recorded identity and byte budget. The Project version uses paths under
the chosen workspace's component mounts. Repairing an incomplete store
is a separate action; neither command contacts an LFS service.

A local development Run can assemble Gitlinks in more than one
Project repository. Bind the full mounted path of each Gitlink to an
explicit donor and name the component that supplies the pipeline:

```sh
ravel pipeline run-gitlinks pipeline.toml --snapshot "$snapshot" \
  --component app --bind apps/front/deps/codec=/local/qoi.git \
  --bind internal/tools/deps/reference=/local/zlib-ng.git --trusted-host
```

The recorded Git commit is selected from the named donor regardless of
its checked-out branch or dirty files. Ravel never follows a submodule
URL or treats a hydrated development Run as protected validation. In
the [QOI and zlib-ng trial](../internal/development/planning/research/ci/PROJECT_GITLINK_DEVELOPMENT_RUN_QOI_ZLIB.json),
two native owners kept separate histories; a single Snapshot supplied
both exact donors and reproduced an independently checked output.

## Move a branch or hand off an entire Project

The local bridge is a guarded transfer between independently managed
references, not a provider for ordinary Git network remotes. Fetch a
pinned Git branch into an inactive native branch and preview first:

```sh
ravel --at native git bridge-fetch /path/to/git-repo --branch main \
  --expect-git GIT_ID --into from-git --plan
```

For an already established native receiver, supply its expected native
tip with `--expect-local`. To send a native revision back, use
`git bridge-push` with `--expect-native` and the approved Git
expectation. Update an appropriate local bare Git branch, or use an
isolated `--review-ref` when you do not want to advance that branch.
An interrupted transfer may leave verified immutable objects that
can be reused; an installed object is not evidence that an expected
ref changed. A failed comparison calls for reviewing both tips, not
dropping the expectations.

For multi-repository delivery, run:

```sh
ravel --at review project git-handoff SNAPSHOT --expect SNAPSHOT --into "$PWD/handoff"
ravel project git-adopt "$PWD/handoff" --expect-receipt RECEIPT \
  --name adopted --into "$PWD/new-project"
```

Handoff writes one independent packed bare Git repository per selected
component. Use `--component-format NAME=sha256` where a different
component format is required. Keep the handoff receipt ID separately.
Adoption checks the pinned bundle and constructs fresh owners and a
fresh native Snapshot. It does not confer the source Project's
authorization, Run history, or rollout state. For native recovery
of published refs and their exact ancestry, choose the
[backup and exchange formats](../reference/storage.md) instead.

The current handoff receipt also records declared component roles and
dependency edges. During adoption, edges among included components are
rebound to their fresh IDs. A selected handoff explicitly reports any
edge omitted by that selection, rather than implying the omitted
repository became available. The current reader also accepts older
schema-1 handoffs, which contain no original role or dependency
evidence. Use a reader that supports schema 2 for new handoffs.
Neither format imports deployment settings, pipeline approval, or
original Project ownership.
