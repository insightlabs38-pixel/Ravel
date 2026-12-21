# `ravel remote`, part 3

[All `remote` reference sections](remote.md)

## `ravel remote zeros3 artifact-push`

```text
Upload one verified artifact by its complete content ID, not its Run

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> artifact-push [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical artifact bytes to publish. Defaults to 512 MiB
      --json
          Emit versioned JSON instead of human-readable output
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 artifact-fetch`

```text
Restore one exact artifact to a fresh directory without importing provenance

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> artifact-fetch [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --select <PATHS>
          Recover only this exact file; repeat for several paths
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes across selected paths. Defaults to 512 MiB
      --resume-dir <RESUME_DIR>
          Keep independently verified parts in this private Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 project-push`

```text
Publish an exact Project Snapshot history by conditional ref update

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-push [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --from <FROM>                [default: main]
      --branch <BRANCH>            [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --expect <EXPECT>            
      --byte-budget <BYTE_BUDGET>  Explicitly admit this many decoded Project object bytes
      --paged-bank                 Publish a paged object catalog for wider Projects; older readers refuse
      --compact-catalog            Write bounded compressed catalog pages. Implies a paged bank
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
  -h, --help                       Print help
```


## `ravel remote zeros3 project-clone`

```text
Restore a verified Project archive from a remote ref into a new directory

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-clone [OPTIONS] --project <PROJECT> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before opening the archive or resume stage if the source moved
      --into <INTO>
          
      --reference <REFERENCE>
          [default: main]
      --resume-dir <RESUME_DIR>
          Save and reuse checked parts in this private, exact-pinned Unix directory
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --byte-budget <BYTE_BUDGET>
          Explicitly admit this many decoded Project object bytes
      --bank <BANK>
          Recover from this exact immutable bank without reading a remote ref
      --packed
          Stream verified history into independent packed repository pools
      --pack-target-bytes <PACK_TARGET_BYTES>
          Soft per-pack stored-data target. One wider Blob may occupy a pack by itself
      --progress
          Write structured transfer phases to stderr, leaving stdout for the receipt
  -h, --help
          Print help
```


## `ravel remote zeros3 project-fetch`

```text
Bring verified S3 Project history into a tracking name, not a published ref

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-fetch [OPTIONS] --into <TRACKING> --expect-snapshot <EXPECT_SNAPSHOT>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          [default: main]
      --into <TRACKING>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --expect-tracking <EXPECT_TRACKING>
          
      --resume-dir <RESUME_DIR>
          Reuse verified parts in an independent, exact-pinned private directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --reuse-local-metadata
          Prefer using checked local metadata to downloading it from the provider
      --byte-budget <BYTE_BUDGET>
          Explicitly admit this many decoded Project object bytes
  -h, --help
          Print help
```


## `ravel remote zeros3 project-describe`

```text
Describe exact Project component pins without downloading any object bodies

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-describe [OPTIONS] --project <PROJECT>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --project <PROJECT>  
      --branch <BRANCH>    [default: main]
      --json               Emit versioned JSON instead of human-readable output
      --resume-read-only   Reuse an existing exact --resume-dir without writing to it
  -h, --help               Print help
```


## `ravel remote zeros3 project-bank-pin`

```text
Capture an exact immutable bank reference for independent read mirrors

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-bank-pin [OPTIONS] --project <PROJECT>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 project-clone-component`

```text
Restore one exact Project component without fetching sibling objects

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-clone-component [OPTIONS] --project <PROJECT> --component <COMPONENT> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENT>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before reading objects if the named Project ref has advanced
      --into <INTO>
          
      --byte-budget <BYTE_BUDGET>
          Explicitly admit this many decoded Project object bytes
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --packed
          Stream the selected component into a verified packed native repository
      --pack-target-bytes <PACK_TARGET_BYTES>
          Soft per-pack stored-data target. One wider Blob may occupy a pack by itself
      --resume-dir <RESUME_DIR>
          Resume checked segmented parts in an independent private Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --sparse-catalog
          Read only paged catalog ranges needed by this component, not the whole bank
      --bank <BANK>
          Recover from this exact immutable bank without reading a remote ref
  -h, --help
          Print help
```


## `ravel remote zeros3 project-export-paths`

```text
Export selected paths from one exact published Project component

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-export-paths [OPTIONS] --project <PROJECT> --component <COMPONENT> --select <PATHS> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENT>
          
      --select <PATHS>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before reading objects if the named Project ref has advanced
      --into <INTO>
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 project-export-workspace`

```text
Export exact components or composed paths into one fresh plain workspace

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-export-workspace [OPTIONS] --project <PROJECT> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENTS>
          
      --select <PATHS>
          Exact mount or path under a mount; repeat to select several paths
      --include-dependencies
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel remote zeros3 list`

```text
Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> list [OPTIONS]

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --project <PROJECT>  List Snapshot heads for this exact Project ID rather than repository branches
      --json               Emit versioned JSON instead of human-readable output
      --limit <LIMIT>      Return up to this many sorted names, even on remotes with thousands of branches
      --after <AFTER>      Exclude this branch and all earlier names; use the preceding page's next_after
      --scope <SCOPE>      List only descendants of this slash-separated branch namespace
      --resume-read-only   Reuse an existing exact --resume-dir without writing to it
  -h, --help               Print help
```


## `ravel remote zeros3 head`

```text
Read one S3 branch ref without listing or fetching

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> head [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --branch <BRANCH>   [default: main]
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote zeros3 blob-layout`

```text
Verify one complete segmented Blob before recording its exact layout identity

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-layout [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --download-budget <DOWNLOAD_BUDGET>
          Maximum bytes to read in verifying the whole Blob. Defaults to 512 MiB
      --json
          Emit versioned JSON instead of human-readable output
      --local-proof
          Prove the layout from the local repository's exact Blob, without fetching remote bodies
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 blob-range-witness`

```text
Write a narrow-read witness from an exact local Blob and its verified remote layout

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-range-witness [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --into <INTO>       
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote zeros3 blob-range`

```text
Read exact range bytes under an independently known, verified layout ID

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-range [OPTIONS] --expect-layout <EXPECT_LAYOUT> --offset <OFFSET> --length <LENGTH> --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-layout <EXPECT_LAYOUT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --offset <OFFSET>
          
      --length <LENGTH>
          
      --into <INTO>
          
      --download-budget <DOWNLOAD_BUDGET>
          Maximum checked body bytes to read. Defaults to 64 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --witness <WITNESS>
          Read smaller checked windows from an exact independently pinned witness
      --expect-witness <EXPECT_WITNESS>
          
  -h, --help
          Print help
```


## `ravel remote zeros3 push`

```text
Upload the exact verified closure before advancing the expected remote head

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> push [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --from <FROM>                [default: @]
      --branch <BRANCH>            [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --expect <EXPECT>            
      --byte-budget <BYTE_BUDGET>  Admit this many standalone repository object bytes instead of 2 GiB
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
  -h, --help                       Print help
```


## `ravel remote zeros3 fetch`

```text
Receive exact immutable objects on a new inactive branch

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> fetch [OPTIONS] --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          [default: main]
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --base <BASE>
          
      --expect-head <EXPECT_HEAD>
          Refuse if the named ref no longer points to this exact Commit
      --resume-dir <RESUME_DIR>
          Store verified large-Blob parts in a separate, exact-head Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --byte-budget <BYTE_BUDGET>
          Admit this many standalone repository object bytes instead of 2 GiB
  -h, --help
          Print help
```


## `ravel remote zeros3 clone`

```text
Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> clone [OPTIONS] --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          [default: main]
      --expect-head <EXPECT_HEAD>
          Refuse if the named ref no longer points to this exact Commit
      --json
          Emit versioned JSON instead of human-readable output
      --into <INTO>
          
      --resume-dir <RESUME_DIR>
          Save checked large-Blob parts in a private exact-ref Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --byte-budget <BYTE_BUDGET>
          Admit this many standalone repository object bytes instead of 2 GiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 export-paths`

```text
Download selected exact paths without cloning the remote graph

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> export-paths [OPTIONS] --select <PATHS> --into <INTO>

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse if the named ref no longer points to this exact Commit
      --json                       Emit versioned JSON instead of human-readable output
      --select <PATHS>             
      --into <INTO>                
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
  -h, --help                       Print help
```


## `ravel remote zeros3 pull`

```text
Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pull [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse before fetching or changing the worktree if this ref advanced
      --json                       Emit versioned JSON instead of human-readable output
      --byte-budget <BYTE_BUDGET>  Admit this many standalone repository object bytes instead of 2 GiB
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
  -h, --help                       Print help
```


## `ravel remote init`

```text
Usage: ravel remote init [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --seed <SEED>                Initialize from a local native repository without sharing its pool
      --json                       Emit versioned JSON instead of human-readable output
      --seed-commit <SEED_COMMIT>  Exact native Commit to retain as the new remote's main branch
      --byte-budget <BYTE_BUDGET>  Override the decoded transfer-byte budget for this build
  -h, --help                       Print help
```


## `ravel remote list`

```text
Usage: ravel remote list [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel remote head`

```text
Read one filesystem-remote branch ref without listing or fetching

Usage: ravel remote head [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --branch <BRANCH>  [default: main]
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel remote compare`

```text
Compare exact local and filesystem-remote Commit histories without fetching

Usage: ravel remote compare [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --from <FROM>      [default: @]
      --branch <BRANCH>  [default: main]
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel remote project-push`

```text
Publish an exact Project Snapshot to a filesystem remote ref

Usage: ravel remote project-push [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --from <FROM>                [default: main]
      --branch <BRANCH>            [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --expect <EXPECT>            
      --byte-budget <BYTE_BUDGET>  Explicit decoded byte budget for the filesystem object-bank transfer
  -h, --help                       Print help
```


## `ravel remote project-clone`

```text
Restore a filesystem remote Project into a new directory

Usage: ravel remote project-clone [OPTIONS] --project <PROJECT> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before opening the archive or resume stage if the source moved
      --into <INTO>
          
      --reference <REFERENCE>
          [default: main]
      --byte-budget <BYTE_BUDGET>
          Explicit decoded byte budget for the filesystem object-bank transfer
  -h, --help
          Print help
```


## `ravel remote project-fetch`

```text
Bring verified Project history into a tracking name, not a published ref

Usage: ravel remote project-fetch [OPTIONS] --into <TRACKING> --expect-snapshot <EXPECT_SNAPSHOT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --branch <BRANCH>
          [default: main]
      --into <TRACKING>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-snapshot <EXPECT_SNAPSHOT>
          Require the exact source Snapshot before copying any objects
      --expect-tracking <EXPECT_TRACKING>
          Require this current tracking Snapshot; otherwise the name must be new
      --byte-budget <BYTE_BUDGET>
          Explicit decoded byte budget for the filesystem object-bank transfer
  -h, --help
          Print help
```


## `ravel remote project-describe`

```text
Describe exact Project component pins without copying any object bodies

Usage: ravel remote project-describe [OPTIONS] --project <PROJECT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --project <PROJECT>  
      --branch <BRANCH>    [default: main]
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel remote project-clone-component`

```text
Restore one exact published component without transferring its siblings

Usage: ravel remote project-clone-component [OPTIONS] --project <PROJECT> --component <COMPONENT> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENT>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before reading objects if the named Project ref has advanced
      --into <INTO>
          
      --packed
          Store this exact history in an independent packed native pool
      --byte-budget <BYTE_BUDGET>
          Admit this many decoded bytes for the selected component closure
  -h, --help
          Print help
```


## `ravel remote project-export-paths`

```text
Export selected paths from one exact published Project component

Usage: ravel remote project-export-paths [OPTIONS] --project <PROJECT> --component <COMPONENT> --select <PATHS> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENT>
          
      --select <PATHS>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          Refuse before reading objects if the named Project ref has advanced
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel remote project-export-workspace`

```text
Export exact components or composed paths into one fresh plain workspace

Usage: ravel remote project-export-workspace [OPTIONS] --project <PROJECT> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project <PROJECT>
          
      --branch <BRANCH>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENTS>
          
      --select <PATHS>
          Exact mount or path under a mount; repeat to select several paths
      --include-dependencies
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel remote project-refs`

```text
List the named refs for one Project on a filesystem remote

Usage: ravel remote project-refs [OPTIONS] --project <PROJECT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --project <PROJECT>  
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel remote push`

```text
Publish a fast-forward at the expected ref (omit --expect for a new ref)

Usage: ravel remote push [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --from <FROM>                [default: @]
      --branch <BRANCH>            [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --expect <EXPECT>            
      --byte-budget <BYTE_BUDGET>  Admit this many decoded filesystem transfer bytes instead of 2 GiB
  -h, --help                       Print help
```

