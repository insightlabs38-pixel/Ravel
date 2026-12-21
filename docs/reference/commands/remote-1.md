# `ravel remote`, part 1

[All `remote` reference sections](remote.md)

## `ravel remote s3`

```text
Use a verified, explicitly configured S3-compatible remote

Usage: ravel remote s3 [OPTIONS] --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> <COMMAND>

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
      --endpoint <ENDPOINT>  
      --json                 Emit versioned JSON instead of human-readable output
      --region <REGION>      [default: us-east-1]
      --bucket <BUCKET>      
      --prefix <PREFIX>      
      --resume-read-only     Reuse an existing exact --resume-dir without writing to it
  -h, --help                 Print help
```


## `ravel remote s3 probe-conditional-writes`

```text
Use a disposable object to diagnose conditional write compatibility; publish nothing

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> probe-conditional-writes [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote s3 init`

```text
Exercise both conditional write guards, then initialize a new prefix

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> init [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --wide-blobs        Allow any single Blob within the existing total transfer budget; requires current Ravel readers
      --json              Emit versioned JSON instead of human-readable output
      --resume-read-only  Reuse an existing exact --resume-dir without writing to it
  -h, --help              Print help
```


## `ravel remote s3 pin-backup-push`

```text
Publish an exact portable artifact backup without moving any remote ref

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-push [OPTIONS] --expect <EXPECT> <BACKUP>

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


## `ravel remote s3 pin-backup-fetch`

```text
Recover an exact portable artifact backup into a new directory

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-fetch [OPTIONS] --into <INTO> <ID>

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


## `ravel remote s3 pin-backup-project`

```text
Recover exact selected files without downloading a complete artifact backup

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-project [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> --into <INTO> --select <FILES> <ID>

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


## `ravel remote s3 pin-backup-import`

```text
Restore one offsite artifact into a local Runtime pin without importing a Run

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-import [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> <ID>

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


## `ravel remote s3 pin-backup-import-all`

```text
Verify and restore a whole offsite pin set without staging an encoded pack

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-import-all [OPTIONS] <ID>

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


## `ravel remote s3 pin-backup-seed`

```text
Prepare a new portable read-only resume seed without recovering the archive

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-seed [OPTIONS] --into <INTO> <ID>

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


## `ravel remote s3 pin-backup-inspect`

```text
Inspect one exact backup manifest and budget requirements without requesting any parts

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> pin-backup-inspect [OPTIONS] <ID>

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


## `ravel remote s3 release-push`

```text
Publish an immutable verified static release archive

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-push [OPTIONS] --expect <EXPECT> <ARCHIVE>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound S3 payload bytes independently of source and logical artifact admission
      --packed-source
          Verify the sealed source in private packed repositories, without changing the archive
  -h, --help
          Print help
```


## `ravel remote s3 release-inspect`

```text
Inspect an exact remote release descriptor without fetching source or output parts

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-inspect [OPTIONS] <ID>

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


## `ravel remote s3 release-fetch`

```text
Recover a verified static release archive into a new directory

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch [OPTIONS] --into <INTO> <ID>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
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


## `ravel remote s3 release-fetch-source`

```text
Restore only the native Project source of an exact release, without fetching outputs

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch-source [OPTIONS] --into <INTO> <ID>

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
          
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
  -h, --help
          Print help
```


## `ravel remote s3 release-fetch-outputs`

```text
Recover exact selected release outputs without downloading their source capsule

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-fetch-outputs [OPTIONS] --artifact <ARTIFACT> --into <INTO> <ID>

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
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --resume-byte-budget <RESUME_BYTE_BUDGET>
          Limit verified part cache storage; defaults to 512 MiB
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound S3 payload bytes independently of source and logical artifact admission
  -h, --help
          Print help
```


## `ravel remote s3 artifact-push`

```text
Upload one verified artifact by its complete content ID, not its Run

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> artifact-push [OPTIONS] <ID>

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


## `ravel remote s3 artifact-fetch`

```text
Restore one exact artifact to a fresh directory without importing provenance

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> artifact-fetch [OPTIONS] --into <INTO> <ID>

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


## `ravel remote s3 project-push`

```text
Publish an exact Project Snapshot history by conditional ref update

Usage: ravel remote s3 --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-push [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --from <FROM>                [default: main]
      --branch <BRANCH>            [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --expect <EXPECT>            
      --byte-budget <BYTE_BUDGET>  Explicitly admit this many decoded Project object bytes
      --paged-bank                 Publish a paged object catalog for wider Projects; older readers refuse
      --resume-read-only           Reuse an existing exact --resume-dir without writing to it
      --compact-catalog            Write bounded compressed catalog pages. Implies a paged bank
  -h, --help                       Print help
```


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

