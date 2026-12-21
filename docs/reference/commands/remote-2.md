# `ravel remote`, part 2

[All `remote` reference sections](remote.md)

## `ravel remote s3 project-clone`

```text
Restore a verified Project archive from a remote ref into a new directory

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-clone [OPTIONS] --project <PROJECT> --into <INTO>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --resume-dir <RESUME_DIR>
          Save and reuse checked parts in this private, exact-pinned Unix directory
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


## `ravel remote s3 project-fetch`

```text
Bring verified S3 Project history into a tracking name, not a published ref

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-fetch [OPTIONS] --into <TRACKING> --expect-snapshot <EXPECT_SNAPSHOT>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --reuse-local-metadata
          Prefer using checked local metadata to downloading it from the provider
      --byte-budget <BYTE_BUDGET>
          Explicitly admit this many decoded Project object bytes
  -h, --help
          Print help
```


## `ravel remote s3 project-describe`

```text
Describe exact Project component pins without downloading any object bodies

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-describe [OPTIONS] --project <PROJECT>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --project <PROJECT>  
      --branch <BRANCH>    [default: main]
      --json               Emit versioned JSON instead of human-readable output
      --resume-read-only   Reuse an existing exact --resume-dir without writing to it
  -h, --help               Print help
```


## `ravel remote s3 project-bank-pin`

```text
Capture an exact immutable bank reference for independent read mirrors

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-bank-pin [OPTIONS] --project <PROJECT>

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


## `ravel remote s3 project-clone-component`

```text
Restore one exact Project component without fetching sibling objects

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-clone-component [OPTIONS] --project <PROJECT> --component <COMPONENT> --into <INTO>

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
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --byte-budget <BYTE_BUDGET>
          Explicitly admit this many decoded Project object bytes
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


## `ravel remote s3 project-export-paths`

```text
Export selected paths from one exact published Project component

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-export-paths [OPTIONS] --project <PROJECT> --component <COMPONENT> --select <PATHS> --into <INTO>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel remote s3 project-export-workspace`

```text
Export exact components or composed paths into one fresh plain workspace

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-export-workspace [OPTIONS] --project <PROJECT> --into <INTO>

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
      --paths-from <PATHS_FROM>
          Read a bounded UTF-8 file of literal mounted selectors, one per line
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Maximum input manifest bytes, default 1 MiB
      --include-dependencies
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel remote s3 list`

```text
Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> list [OPTIONS]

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


## `ravel remote s3 head`

```text
Read one S3 branch ref without listing or fetching

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> head [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --branch <BRANCH>   [default: main]
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote s3 blob-layout`

```text
Verify one complete segmented Blob before recording its exact layout identity

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-layout [OPTIONS] <ID>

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


## `ravel remote s3 blob-range-witness`

```text
Write a narrow-read witness from an exact local Blob and its verified remote layout

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-range-witness [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --into <INTO>       
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote s3 blob-range`

```text
Read exact range bytes under an independently known, verified layout ID

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> blob-range [OPTIONS] --expect-layout <EXPECT_LAYOUT> --offset <OFFSET> --length <LENGTH> --into <INTO> <ID>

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


## `ravel remote s3 push`

```text
Upload the exact verified closure before advancing the expected remote head

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> push [OPTIONS]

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


## `ravel remote s3 fetch`

```text
Receive exact immutable objects on a new inactive branch

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> fetch [OPTIONS] --into <INTO>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --byte-budget <BYTE_BUDGET>
          Admit this many standalone repository object bytes instead of 2 GiB
  -h, --help
          Print help
```


## `ravel remote s3 clone`

```text
Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> clone [OPTIONS] --into <INTO>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --byte-budget <BYTE_BUDGET>
          Admit this many standalone repository object bytes instead of 2 GiB
  -h, --help
          Print help
```


## `ravel remote s3 export-paths`

```text
Download selected exact paths without cloning the remote graph

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> export-paths [OPTIONS] --select <PATHS> --into <INTO>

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


## `ravel remote s3 pull`

```text
Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pull [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse before fetching or changing the worktree if this ref advanced
      --json                       Emit versioned JSON instead of human-readable output
      --byte-budget <BYTE_BUDGET>  Admit this many standalone repository object bytes instead of 2 GiB
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
  -h, --help                       Print help
```


## `ravel remote zeros3`

```text
Probe an explicitly trusted ZeroS3 program, then use verified local S3 exchange

Usage: ravel remote zeros3 [OPTIONS] --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> <COMMAND>

Commands:
  probe-conditional-writes  Use a disposable object to diagnose conditional write compatibility; publish nothing
  init                      Exercise both conditional write guards, then initialize a new prefix
  pin-backup-push           Publish an exact portable artifact backup without moving any remote ref
  pin-backup-channel        Observe an offsite channel's exact backup ID without downloading it
  pin-backup-fetch          Recover an exact portable artifact backup into a new directory
  pin-backup-project        Recover exact selected files without downloading a complete artifact backup
  pin-backup-import         Restore one offsite artifact into a local Runtime pin without importing a Run
  pin-backup-import-all     Verify and restore a whole offsite pin set without staging an encoded pack
  pin-backup-seed           Prepare a new portable read-only resume seed without recovering the archive
  pin-backup-inspect        Inspect one exact backup manifest and budget requirements without requesting any parts
  project-archive-paths     Recover exact mounted paths from a framed offsite Project archive
  project-archive-check     Verify all records, exact pins and checksum of an offsite Project archive
  project-archive-push      Publish exactly one immutable Project archive without writing a remote ref
  release-push              Publish an immutable verified static release archive
  release-inspect           Inspect an exact remote release descriptor without fetching source or output parts
  release-compare           Compare two pinned release descriptors without downloading any body parts
  release-fetch             Recover a verified static release archive into a new directory
  release-fetch-source      Restore only the native Project source of an exact release, without fetching outputs
  release-fetch-outputs     Recover exact selected release outputs without downloading their source capsule
  artifact-push             Upload one verified artifact by its complete content ID, not its Run
  artifact-fetch            Restore one exact artifact to a fresh directory without importing provenance
  project-push              Publish an exact Project Snapshot history by conditional ref update
  project-clone             Restore a verified Project archive from a remote ref into a new directory
  project-fetch             Bring verified S3 Project history into a tracking name, not a published ref
  project-describe          Describe exact Project component pins without downloading any object bodies
  project-bank-pin          Capture an exact immutable bank reference for independent read mirrors
  project-clone-component   Restore one exact Project component without fetching sibling objects
  project-export-paths      Export selected paths from one exact published Project component
  project-export-workspace  Export exact components or composed paths into one fresh plain workspace
  list                      
  head                      Read one S3 branch ref without listing or fetching
  blob-layout               Verify one complete segmented Blob before recording its exact layout identity
  blob-range-witness        Write a narrow-read witness from an exact local Blob and its verified remote layout
  blob-range                Read exact range bytes under an independently known, verified layout ID
  push                      Upload the exact verified closure before advancing the expected remote head
  fetch                     Receive exact immutable objects on a new inactive branch
  clone                     
  export-paths              Download selected exact paths without cloning the remote graph
  pull                      
  help                      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --program <PROGRAM>    Local trusted ZeroS3 executable; Ravel invokes its documented probe
      --endpoint <ENDPOINT>  
      --json                 Emit versioned JSON instead of human-readable output
      --region <REGION>      [default: us-east-1]
      --bucket <BUCKET>      
      --prefix <PREFIX>      
      --resume-read-only     Reuse an existing exact --resume-dir without writing to it
  -h, --help                 Print help
```


## `ravel remote zeros3 probe-conditional-writes`

```text
Use a disposable object to diagnose conditional write compatibility; publish nothing

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> probe-conditional-writes [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote zeros3 init`

```text
Exercise both conditional write guards, then initialize a new prefix

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> init [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --wide-blobs        Allow any single Blob within the existing total transfer budget; requires current Ravel readers
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote zeros3 pin-backup-push`

```text
Publish an exact portable artifact backup without moving any remote ref

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-push [OPTIONS] --expect <EXPECT> <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --channel <CHANNEL>
          Optional recovery channel to advance only after full verified upload
      --json
          Emit versioned JSON instead of human-readable output
      --expect-channel <EXPECT_CHANNEL>
          Prior exact backup ID. Omit this when creating a new channel
      --artifact-budget <ARTIFACT_BUDGET>
          Logical distinct payload bytes admitted by the checked archive
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Encoded pack plus manifest bytes admitted for transfer (default: 2 GiB)
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 pin-backup-channel`

```text
Observe an offsite channel's exact backup ID without downloading it

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-channel [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote zeros3 pin-backup-fetch`

```text
Recover an exact portable artifact backup into a new directory

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-fetch [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Logical distinct payload bytes admitted by the checked archive
      --json
          Emit versioned JSON instead of human-readable output
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Encoded pack plus manifest bytes admitted for transfer (default: 2 GiB)
      --resume-dir <RESUME_DIR>
          Retain checked parts in a private cache bound to this exact backup
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit retained encoded part bytes, independently of archive budgets
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 pin-backup-project`

```text
Recover exact selected files without downloading a complete artifact backup

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-project [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> --into <INTO> --select <FILES> <ID>

Arguments:
  <ID>  Exact independently recorded backup identity

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --pin <PIN>
          
      --expect-artifact <EXPECT_ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --into <INTO>
          
      --select <FILES>
          Select exact relative file paths (repeatable)
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes of selected output files
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Maximum manifest plus verified part bytes read, not the whole pack size
  -h, --help
          Print help
```


## `ravel remote zeros3 pin-backup-import`

```text
Restore one offsite artifact into a local Runtime pin without importing a Run

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-import [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> <ID>

Arguments:
  <ID>  Exact independently recorded backup identity

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --pin <PIN>
          
      --expect-artifact <EXPECT_ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --as <LOCAL_NAME>
          Use this local pin name instead of the archive name
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes of the one pinned artifact
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Maximum manifest plus verified part bytes read, not the whole backup size
  -h, --help
          Print help
```


## `ravel remote zeros3 pin-backup-import-all`

```text
Verify and restore a whole offsite pin set without staging an encoded pack

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-import-all [OPTIONS] <ID>

Arguments:
  <ID>  Exact independently recorded backup identity

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --prefix <PREFIX>
          Optional local namespace for every imported pin
      --json
          Emit versioned JSON instead of human-readable output
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Aggregate distinct decoded bytes across the complete pin set
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Complete encoded pack plus manifest budget, before any part request
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```

