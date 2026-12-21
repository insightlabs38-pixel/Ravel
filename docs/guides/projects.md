# Projects, Changes, and Workspaces

Use an ordinary repository for versions of one independently owned
component. Use a **Project** when the combination of exact component
revisions matters to a build or release. Adding a component creates a
Project mount and binding. It does not merge its history, change its active
branch, or transfer ownership.

With two already initialized repositories, each carrying a Commit on
`main`, create a separate empty directory for the Project:

```sh
mkdir review
ravel --at review project init product
ravel --at review project component add codec --repo "$PWD/codec" --mount deps/codec
ravel --at review project component add app --repo "$PWD/app" --mount apps/app --requires codec
ravel --at review project snapshot create
ravel --at review project show
ravel --at review project doctor main --deep
```

Here `--repo` resolves from the caller's working directory. Use absolute
repository paths if running the commands from somewhere different. The
published Snapshot carries each native repository identity, exact Commit
and Tree, and the versioned manifest describing mounts. Changing the
working directory contents does not move that pin.

**Changes** represent evolving work separately from one immutable revision.
A coordinated Change Set can propose independently authored component
commits and verify the intended composition. Preparation and publication
are separate: a Project policy may require a fresh Run bound to the
exact proposal. A successful speculative Run or a cached output does not
become approval.

For read-only review or offline delivery, prefer an exact Snapshot
selector and a fresh workspace or a mounted path projection. For work you
intend to edit, use the named writable workspace flow. It has its own
component checkouts. A proposal preview and a fresh scoped projection do
not implicitly rewrite your ordinary worktree.

`project smartlog`, Snapshot history, and the Change Set commands expose
relationships without combining all the histories into one Git-like
monorepo. The [Project architecture notes](../internal/development/planning/subsystems/project/PROJECT_HISTORY.md)
distinguish historical queries from mutation. See the protected two-owner
example in [the integration script](../../scripts/dogfood.sh).

## Review backports across owners

`ravel project backport-status --release SNAPSHOT --upstream SNAPSHOT`
compares the corresponding component histories independently. It reports
exact copied or containing edits, inverses, partial matches, and missing
changes. `--plan` adds an in-memory replay preview; it does not stage
files, create a proposal or give approval. Preserve the exact inspected
Snapshot IDs when sharing the result.

`project trace-change --component NAME --commit ID --from SNAPSHOT`
follows an edit through retained Project history. It can separately trace
a known fix. `project change-set overlap` reports exact copies already
landed and same-change pending proposals without publishing them.

In the [real two-owner backport rehearsal](../internal/development/planning/research/vcs/ZLIB_NG_PROJECT_BACKPORT.json),
the independent app was unchanged. The Project and standalone counts
agreed on the zlib-ng component: 67 copied, 12 partial, and 1,088 missing.
The tested absent edit had a clean, exact two-path replay preview, with
no refs advanced. An exact edit comparison is not a behavioral proof.
