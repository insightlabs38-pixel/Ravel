# `ravel remote`, part 2

[All `remote` reference sections](remote.md)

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
      --include-dependencies
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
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
  pin-backup-fetch          Recover an exact portable artifact backup into a new directory
  pin-backup-project        Recover exact selected files without downloading a complete artifact backup
  pin-backup-import         Restore one offsite artifact into a local Runtime pin without importing a Run
  pin-backup-import-all     Verify and restore a whole offsite pin set without staging an encoded pack
  pin-backup-seed           Prepare a new portable read-only resume seed without recovering the archive
  pin-backup-inspect        Inspect one exact backup manifest and budget requirements without requesting any parts
  release-push              Publish an immutable verified static release archive
  release-inspect           Inspect an exact remote release descriptor without fetching source or output parts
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
          
      --artifact-budget <ARTIFACT_BUDGET>
          Logical distinct payload bytes admitted by the checked archive
      --json
          Emit versioned JSON instead of human-readable output
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Encoded pack plus manifest bytes admitted for transfer (default: 2 GiB)
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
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


## `ravel remote zeros3 pin-backup-seed`

```text
Prepare a new portable read-only resume seed without recovering the archive

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-seed [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  Exact independently recorded backup identity

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Maximum checked part bytes to retain (default: 512 MiB)
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Maximum manifest and part bytes to admit (default: 2 GiB)
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 pin-backup-inspect`

```text
Inspect one exact backup manifest and budget requirements without requesting any parts

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-inspect [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --artifact-budget <ARTIFACT_BUDGET>
          Logical distinct payload bytes admitted by the checked archive
      --at <AT>
          Directory from which to resolve repository and project context
      --json
          Emit versioned JSON instead of human-readable output
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Encoded pack plus manifest bytes admitted for transfer (default: 2 GiB)
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 release-push`

```text
Publish an immutable verified static release archive

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-push [OPTIONS] --expect <EXPECT> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Explicit logical artifact admission for a large archive
      --json
          Emit versioned JSON instead of human-readable output
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound S3 payload bytes independently of source and logical artifact admission
      --packed-source
          Verify the sealed source in private packed repositories, without changing the archive
  -h, --help
          Print help
```


## `ravel remote zeros3 release-inspect`

```text
Inspect an exact remote release descriptor without fetching source or output parts

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-inspect [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Compare expected payload bytes with this transfer budget (default: 2 GiB)
      --json
          Emit versioned JSON instead of human-readable output
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
  -h, --help
          Print help
```


## `ravel remote zeros3 release-fetch`

```text
Recover a verified static release archive into a new directory

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Explicit logical artifact admission before requesting any payload
      --json
          Emit versioned JSON instead of human-readable output
      --resume-dir <RESUME_DIR>
          Keep independently verified parts in this private Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound S3 payload bytes independently of source and logical artifact admission
      --packed-source
          Verify the sealed source in private packed repositories, without changing the archive
  -h, --help
          Print help
```


## `ravel remote zeros3 release-fetch-source`

```text
Restore only the native Project source of an exact release, without fetching outputs

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch-source [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --packed-source
          Restore native source using independent packed repositories
      --resume-dir <RESUME_DIR>
          
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
  -h, --help
          Print help
```


## `ravel remote zeros3 release-fetch-outputs`

```text
Recover exact selected release outputs without downloading their source capsule

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch-outputs [OPTIONS] --artifact <ARTIFACT> --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --artifact <ARTIFACT>
          
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --select <PATHS>
          Recover only this exact output path; repeat for more
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes across the selected outputs
      --resume-dir <RESUME_DIR>
          Keep independently verified parts in this private Unix directory
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound S3 payload bytes independently of source and logical artifact admission
  -h, --help
          Print help
```

