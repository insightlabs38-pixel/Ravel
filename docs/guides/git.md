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

## Adopt one branch from a complete Git bundle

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
in the supported wire formats. An incremental bundle with missing
prerequisite history, or a filtered bundle, is refused. It does not
select other advertised branches or tags on your behalf.

`--bundle-byte-budget` admits separately measured stored container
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

Use preservation options deliberately:

| Option | Intent | Boundary |
| --- | --- | --- |
| `--preserve-signed` | Retain the opaque bytes of supported signed Git commits and tags for exact same-format export | Does not verify the signer's key, replace Git's signature tools, or let newly written Ravel metadata reuse the signature |
| `--preserve-encoding` | Carry an exact supported legacy encoding declaration and message bytes | Does not transcode an old message into the native platform's preferred encoding |
| `--preserve-object-tags` | Keep annotated tags that designate other object kinds or Tags | Not every tag denotes a checkoutable commit |
| `--preserve-gitlinks` | Keep Gitlink mode and each independent pinned Git object ID | Does not fetch submodules or make an unbound Gitlink checkoutable |
| `--preserve-device-names` | Retain otherwise nonportable Windows device basenames in bare Git history | Never creates those names as working files |

On Linux and macOS, add `--checkout-safe-links` to `--checkout` for
a freshly imported tree with checked symbolic links. A link must name an
ordinary in-tree resolution under the exact exported selection. A target
missing from the exported selection, an unsupported chain, or a path
outside its allowed tree is refused instead of being rewritten. For
portable inspection on a host that cannot represent the link, use
`materialize --literal-links` in a fresh destination. It stores the
target text in an ordinary file, which intentionally has different
filesystem semantics from a link.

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

For a large ordinary Blob, `--large-blob-budget` grants a total decoded
budget for the streaming path. It does not raise unrelated branch,
object, or multipart budgets. `--compact-blobs` and
`--group-metadata` are physical layout choices for a new native import;
they do not rewrite native history IDs. When exporting a large graph,
`git export --packed` writes an indexed pack instead of creating one
loose Git file per object. Add `--durable` if the freshly exported
payload files need explicit flushing before publication.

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
