# `ravel git`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Import/export complete local Git repositories without executing Git

Usage: ravel git [OPTIONS] <COMMAND>

Commands:
  import-borrowed  Import an exact Commit from a shared Git clone using only approved local donors
  import           Import complete local SHA-1 or SHA-256 history into a new native repository
  import-bundle    Adopt exactly reviewed refs from complete or incremental local Git bundles, without fetching
  capture-ref-set  Write a JSON manifest of explicitly selected local Git branch and tag object IDs
  gitlinks         Show the exact independent Git submodule pins in a native revision
  edit-gitlinks    Atomically add, repin and remove exact local Gitlinks on an inactive branch
  repin-link       Commit one exact Gitlink update on an inactive native branch
  materialize      Export one native tree with every Gitlink bound to an explicit local donor
  materialize-lfs  Restore explicitly selected Git LFS payloads from a local object store
  inspect          Inspect selected local Git history without creating a native repository
  check            Check exact Git round-trip compatibility in disposable scratch
  compare          Compare a local Git branch to one native revision without moving either ref
  export           Export native branches and tags, or one exact revision, to a new bare Git repository
  bridge-fetch     Preview or fetch a pinned local Git branch into an inactive native branch
  bridge-push      Publish an exact native revision to a local Git branch or isolated review ref
  map              Look up a full SHA-1 or SHA-256 Git object ID from import
  map-native       Show original Git IDs actually recorded for a native object
  help             Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel git import-borrowed`

```text
Import an exact Commit from a shared Git clone using only approved local donors

Usage: ravel git import-borrowed [OPTIONS] --donor <DONOR> --into <INTO> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from-commit <FROM_COMMIT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --ref-set <REF_SET>
          Restore the exact reviewed branch and tag pins instead of one Commit
      --ref-budget <REF_BUDGET>
          Bound the number of reviewed refs
      --donor <DONOR>
          An approved independent local object store; repeat for multiple donors
      --into <INTO>
          
      --checkout
          Materialize the exact result as an ordinary native working tree
      --checkout-safe-links
          Install checked relative symbolic links in the fresh working tree
      --primary-copy-budget <PRIMARY_COPY_BUDGET>
          Maximum stored bytes copied from the clone's own object database [default: 536870912]
      --decoded-byte-budget <DECODED_BYTE_BUDGET>
          Independently bound decoded Git object bytes across the local stores
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Admit trusted local Git streaming of oversized selected Blobs
  -h, --help
          Print help
```


## `ravel git import`

```text
Import complete local SHA-1 or SHA-256 history into a new native repository

Usage: ravel git import [OPTIONS] --into <INTO> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          New native repository directory to create
      --branch <BRANCH>
          Import just this exact local branch and its ancestry, without tags
      --json
          Emit versioned JSON instead of human-readable output
      --from-commit <FROM_COMMIT>
          Import the exact complete Git Commit ID as native main, independent of source refs
      --ref-set <REF_SET>
          Restore a manifest of exact local Git branch and tag object IDs
      --checkout
          Also materialize the imported active branch before publishing the new repository
      --checkout-safe-links
          Install checked relative symbolic links in the fresh working tree
      --preserve-signed
          Preserve opaque Git commit and tag signatures for exact same-format export
      --strict-metadata
          Reject otherwise preservable signatures, legacy encodings and submodule pins
      --linked-common <LINKED_COMMON>
          Explicit common Git repository; detached linked worktrees require --from-commit
      --complete-donor <COMPLETE_DONOR>
          Complete offline Git object store for reconstructing a shallow branch
      --reftable
          Read an approved local Git reftable with the trusted Git executable
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Override the oversized Blob allowance and authorize local Git where native streaming is unavailable
      --preserve-gitlinks
          Preserve exact submodule pins (default on Linux, macOS and Windows). Checkout still requires bindings
      --preserve-object-tags
          Preserve annotated Git tags of Blobs, Trees and other Tags
      --preserve-encoding
          Retain an exact legacy message encoding declaration and original bytes
      --preserve-device-names
          Preserve Windows device basenames as history only, never working files
      --compact-blobs
          Store ordinary history Blobs directly in verified compact packs
      --group-metadata
          Group a bounded cohort of history Trees and Commits before publication
      --loose
          Keep imported records loose instead of packing when history grows
      --local-partial
          Read shallow or partial local history offline. Missing objects are never fetched
      --missing-from <MISSING_FROM>
          Supply missing exact objects from approved offline repositories. Repeat to add donors in order
      --ref-budget <REF_BUDGET>
          Explicit ref-row admission; the default remains 10,000
      --object-budget <OBJECT_BUDGET>
          Explicit typed object and dependency-frontier budget (default: one million)
      --progress
          Write migration phases as newline-separated JSON to stderr
  -h, --help
          Print help
```


## `ravel git import-bundle`

```text
Adopt exactly reviewed refs from complete or incremental local Git bundles, without fetching

Usage: ravel git import-bundle [OPTIONS] --into <INTO> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --branch <BRANCH>
          Branch advertised by the independently received Git bundle
      --json
          Emit versioned JSON instead of human-readable output
      --expect-git <EXPECT_GIT>
          Full independently expected Git Commit for this branch
      --ref-set <REF_SET>
          Select independently reviewed branches and tags advertised by the final bundle
      --ref-budget <REF_BUDGET>
          Limit the number of reviewed branch and tag roots
      --base-bundle <BASE_BUNDLES>
          Earlier local bundle providing prerequisites; repeat in oldest-first order
      --bundle-byte-budget <BUNDLE_BYTE_BUDGET>
          Limit combined stored bytes of final and base bundles (default: 512 MiB)
      --object-budget <OBJECT_BUDGET>
          Independently bound pack records and native graph verification
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Explicitly admit oversized ordinary Git Blobs in the native import
      --checkout
          Materialize the imported active branch in the new native repository
      --checkout-safe-links
          Install checked relative symbolic links in the fresh working tree
  -h, --help
          Print help
```


## `ravel git capture-ref-set`

```text
Write a JSON manifest of explicitly selected local Git branch and tag object IDs

Usage: ravel git capture-ref-set [OPTIONS] --head <HEAD> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --head <HEAD>        
      --branch <BRANCHES>  
      --json               Emit versioned JSON instead of human-readable output
      --tag <TAGS>         
      --reftable           Use approved local Git to read a reftable instead of the Git files ref store
  -h, --help               Print help
```


## `ravel git gitlinks`

```text
Show the exact independent Git submodule pins in a native revision

Usage: ravel git gitlinks [OPTIONS] [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --with-config  Also verify and show the exact ordinary .gitmodules Blob, when present
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel git edit-gitlinks`

```text
Atomically add, repin and remove exact local Gitlinks on an inactive branch

Usage: ravel git edit-gitlinks [OPTIONS] --branch <BRANCH> --expect-native <EXPECT_NATIVE> --message <MESSAGE> <PLAN>

Arguments:
  <PLAN>  Schema-1 JSON edit plan; donor paths are relative to this file

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --branch <BRANCH>                
      --expect-native <EXPECT_NATIVE>  
      --json                           Emit versioned JSON instead of human-readable output
  -m, --message <MESSAGE>              
      --author-name <AUTHOR_NAME>      
      --author-email <AUTHOR_EMAIL>    
      --object-budget <OBJECT_BUDGET>  Bound the exact native graph proof before ref publication
  -h, --help                           Print help
```


## `ravel git repin-link`

```text
Commit one exact Gitlink update on an inactive native branch

Usage: ravel git repin-link [OPTIONS] --branch <BRANCH> --expect-native <EXPECT_NATIVE> --expect-link <EXPECT_LINK> --donor <DONOR> --commit <GIT_COMMIT> --message <MESSAGE> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --branch <BRANCH>                
      --expect-native <EXPECT_NATIVE>  Only update this exact current native Commit
      --json                           Emit versioned JSON instead of human-readable output
      --expect-link <EXPECT_LINK>      The currently recorded exact Git Commit ID
      --donor <DONOR>                  An independently approved local Git repository containing the new commit
      --commit <GIT_COMMIT>            The exact new Git Commit to record, never a ref or symbolic name
  -m, --message <MESSAGE>              
      --author-name <AUTHOR_NAME>      Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>    Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                           Print help
```


## `ravel git materialize`

```text
Export one native tree with every Gitlink bound to an explicit local donor

Usage: ravel git materialize [OPTIONS] --into <INTO> --bind <BINDINGS> [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          New directory to create; an existing path is never overwritten
      --json
          Emit versioned JSON instead of human-readable output
      --path <PATHS>
          Select literal exported paths, including inside explicitly bound Gitlinks
      --bind <BINDINGS>
          Bind one exact native path to its complete local Git object store (PATH=REPO)
      --lfs <LFS_BINDINGS>
          Hydrate one selected LFS pointer from an explicit local store (PATH=DIR)
      --lfs-byte-budget <LFS_BYTE_BUDGET>
          Bound total hydrated bytes independently of the Git donor metadata and bodies
      --donor-budget <DONOR_BUDGET>
          Maximum decoded bytes examined across all independent donor snapshots [default: 536870912]
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Use trusted local Git to stream oversized donor Blobs up to this total
      --safe-links
          Preserve safe relative symbolic links within each independent mount (Linux/macOS)
      --literal-links
          Export stored link target bytes as ordinary files; never create or follow links
  -h, --help
          Print help
```


## `ravel git materialize-lfs`

```text
Restore explicitly selected Git LFS payloads from a local object store

Usage: ravel git materialize-lfs [OPTIONS] --store <STORE> --path <PATHS> --into <INTO> [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --store <STORE>              The explicitly approved Git LFS objects directory, not a URL
      --json                       Emit versioned JSON instead of human-readable output
      --path <PATHS>               
      --into <INTO>                
      --byte-budget <BYTE_BUDGET>  [default: 2147483648]
  -h, --help                       Print help
```


## `ravel git inspect`

```text
Inspect selected local Git history without creating a native repository

Usage: ravel git inspect [OPTIONS] <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>             Directory from which to resolve repository and project context
      --branch <BRANCH>     
      --json                Emit versioned JSON instead of human-readable output
      --summarize-blockers  Count supported diagnostic blocker categories instead of stopping at the first
  -h, --help                Print help
```


## `ravel git check`

```text
Check exact Git round-trip compatibility in disposable scratch

Usage: ravel git check [OPTIONS] <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          
      --json
          Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>
          
      --from-commit <FROM_COMMIT>
          Verify one exact Git Commit independent of current refs
      --borrowed-donor <BORROWED_DONOR>
          Use this explicit independent local donor for a shared clone (repeatable)
      --primary-copy-budget <PRIMARY_COPY_BUDGET>
          Bound stored primary data copied from the shared clone
      --linked-common <LINKED_COMMON>
          Authorize the common Git repository of a linked worktree
      --ref-set <REF_SET>
          Rehearse the exact heads and tags captured in a reviewed ref manifest
      --reftable
          Read exact heads and tags from an approved local reftable
      --local-partial
          Check an explicitly approved partial or shallow source offline
      --missing-from <MISSING_FROM>
          Supply exact missing objects from local donors, never from a remote
      --preserve-signed
          Verify exact reverse export with preserved Git commit signatures
      --strict-metadata
          Rehearse without preserving signatures, legacy encodings or submodule pins
      --preserve-gitlinks
          Verify exact submodule pins (default on Linux, macOS and Windows)
      --preserve-object-tags
          
      --preserve-encoding
          
      --preserve-device-names
          Retain Windows device names only in exact Git history
      --packed
          Keep verified Blob bodies packed in both disposable repositories
      --decoded-byte-budget <DECODED_BYTE_BUDGET>
          Maximum decoded source bytes (default: 512 MiB)
      --object-budget <OBJECT_BUDGET>
          Maximum typed objects and pending graph work (default: 65,536)
      --ref-budget <REF_BUDGET>
          Maximum scanned ref rows (default: 10,000)
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Override the oversized Blob allowance and authorize local Git where native streaming is unavailable
  -h, --help
          Print help
```


## `ravel git compare`

```text
Compare a local Git branch to one native revision without moving either ref

Usage: ravel git compare [OPTIONS] --branch <BRANCH> --against <AGAINST> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --branch <BRANCH>    
      --against <AGAINST>  
      --json               Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>  
  -h, --help               Print help
```


## `ravel git export`

```text
Export native branches and tags, or one exact revision, to a new bare Git repository

Usage: ravel git export [OPTIONS] --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --from <FROM>
          Export only the selected Commit and its ancestors
      --json
          Emit versioned JSON instead of human-readable output
      --branch <BRANCH>
          Name the single exported branch (defaults to main)
      --algorithm <ALGORITHM>
          Git object format of the new repository (sha1 or sha256) [default: sha1]
      --packed
          Stream objects into an indexed Git pack in the new repository
      --loose
          Keep loose Git objects even when the verified history is large
      --durable
          Also flush all exported payload files before publishing (slower)
      --reftable
          Use trusted local Git to publish a bare repository with reftable refs
      --preserve-device-names
          Export retained Windows device names into bare Git tree objects only
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Override the 512 MiB aggregate native streaming allowance for oversized Blobs
      --ref-budget <REF_BUDGET>
          Explicit ref-row admission; the default remains 10,000
      --object-budget <OBJECT_BUDGET>
          Explicit typed object and dependency-frontier budget (default: one million)
      --progress
          Write exact export phases as newline-separated JSON to stderr
  -h, --help
          Print help
```


## `ravel git bridge-fetch`

```text
Preview or fetch a pinned local Git branch into an inactive native branch

Usage: ravel git bridge-fetch [OPTIONS] --branch <BRANCH> --expect-git <EXPECT_GIT> --into <INTO> <SOURCE>

Arguments:
  <SOURCE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          
      --expect-git <EXPECT_GIT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --into <INTO>
          
      --expect-local <EXPECT_LOCAL>
          
      --preserve-signed
          
      --preserve-gitlinks
          Retain typed submodule pins without opening their repositories
      --plan
          Verify the proposed transfer in scratch without changing the receiver
      --reuse-boundary
          Reuse the prior exact native tracking tip, then verify the whole new closure
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Admit this many decoded bytes of oversized Blobs in the exact retained source
      --decoded-byte-budget <DECODED_BYTE_BUDGET>
          Admit this many decoded bytes of newly translated Git objects
      --object-budget <OBJECT_BUDGET>
          Bound Git graph translation and exact native closure verification
      --packed
          Put new bounded Blob bodies in packs on an already fenced receiver
      --missing-from <MISSING_FROM>
          Approve a local fallback object store for a shallow or partial source
      --borrowed-primary-budget <BORROWED_PRIMARY_BUDGET>
          Copy at most this many primary stored bytes from a shared Git clone
      --linked-common <LINKED_COMMON>
          Approve the common Git object store of this linked source worktree
      --reftable
          Read the exact branch from a local Git reftable, without writing Git refs
  -h, --help
          Print help
```


## `ravel git bridge-push`

```text
Publish an exact native revision to a local Git branch or isolated review ref

Usage: ravel git bridge-push [OPTIONS] --expect-native <EXPECT_NATIVE> <TARGET>

Arguments:
  <TARGET>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          Name of the branch in a bare Git repository
      --json
          Emit versioned JSON instead of human-readable output
      --review-ref <REVIEW_REF>
          Name beneath refs/ravel/review; never moves a local Git branch
      --from <FROM>
          [default: @]
      --expect-native <EXPECT_NATIVE>
          
      --expect-git <EXPECT_GIT>
          
      --expect-absent
          
      --plan
          
      --object-budget <OBJECT_BUDGET>
          Explicit typed object budget for verification and translation of the source closure
      --packed
          Install the exact missing Git objects as an immutable pack and index
      --preserve-device-names
          Preserve Windows device names only in bare Git objects; no checkout is performed
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Maximum total decoded bytes of oversized Blobs in the published closure
      --reftable
          Require a local bare Git reftable and use its checked ref transaction
  -h, --help
          Print help
```


## `ravel git map`

```text
Look up a full SHA-1 or SHA-256 Git object ID from import

Usage: ravel git map [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel git map-native`

```text
Show original Git IDs actually recorded for a native object

Usage: ravel git map-native [OPTIONS] [ID]

Arguments:
  [ID]  Native object ID; omit to use the current native Commit

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

