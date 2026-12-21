# `ravel remote`, part 3

[All `remote` reference sections](remote.md)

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


## `ravel remote zeros3 project-archive-paths`

```text
Recover exact mounted paths from a framed offsite Project archive

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-archive-paths [OPTIONS] --expect-project <EXPECT_PROJECT> --expect-snapshot <EXPECT_SNAPSHOT> --path <PATHS> --into <INTO> <ARCHIVE_NAME>

Arguments:
  <ARCHIVE_NAME>  A framed archive name under archive-backups, or a native:ID publication selector

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-project <EXPECT_PROJECT>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --path <PATHS>
          Select an exact path in the Project's composed workspace
      --into <INTO>
          
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Admit this many transferred bytes instead of 2 GiB
      --decode-byte-budget <DECODE_BYTE_BUDGET>
          Limit decoded frame and directory work separately from transfer
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --byte-budget <BYTE_BUDGET>
          Limit checked typed body payload bytes, default 2 GiB
      --object-budget <OBJECT_BUDGET>
          
      --metadata-budget <METADATA_BUDGET>
          
  -h, --help
          Print help
```


## `ravel remote zeros3 project-archive-check`

```text
Verify all records, exact pins and checksum of an offsite Project archive

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-archive-check [OPTIONS] --expect-project <EXPECT_PROJECT> --expect-snapshot <EXPECT_SNAPSHOT> <ARCHIVE_NAME>

Arguments:
  <ARCHIVE_NAME>  A direct archive name or exact native:ID publication selector

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-project <EXPECT_PROJECT>
          Independently pinned Project UUID
      --expect-snapshot <EXPECT_SNAPSHOT>
          Independently pinned primary Snapshot ID
      --json
          Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>
          Directory for a private canonical archive spool (default: system temporary directory)
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Admit this many transferred bytes instead of 2 GiB
      --byte-budget <BYTE_BUDGET>
          Bound checked typed body payload bytes (default: 2 GiB)
      --object-budget <OBJECT_BUDGET>
          Bound the number of canonical native records
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --metadata-budget <METADATA_BUDGET>
          Bound retained record metadata and reassembly index overhead
  -h, --help
          Print help
```


## `ravel remote zeros3 project-archive-push`

```text
Publish exactly one immutable Project archive without writing a remote ref

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> project-archive-push [OPTIONS] --expect-project <EXPECT_PROJECT> --expect-snapshot <EXPECT_SNAPSHOT> <ARCHIVE>

Arguments:
  <ARCHIVE>  Local verified Project archive: raw, compact, or family-framed

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-project <EXPECT_PROJECT>
          Independently pinned Project UUID
      --expect-snapshot <EXPECT_SNAPSHOT>
          Independently pinned primary Snapshot ID
      --json
          Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>
          Directory for private verified preparation (default: system temporary directory)
      --transfer-byte-budget <TRANSFER_BYTE_BUDGET>
          Bound the encoded input and immutable descriptor bytes (default: 2 GiB)
      --byte-budget <BYTE_BUDGET>
          Bound verified typed body payload bytes (default: 2 GiB)
      --object-budget <OBJECT_BUDGET>
          Bound the number of canonical native records
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --metadata-budget <METADATA_BUDGET>
          Bound retained record metadata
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


## `ravel remote zeros3 release-compare`

```text
Compare two pinned release descriptors without downloading any body parts

Usage: ravel remote zeros3 --program <PROGRAM> --endpoint <ENDPOINT> --bucket <BUCKET> --prefix <PREFIX> release-compare [OPTIONS] <BEFORE> <AFTER>

Arguments:
  <BEFORE>  
  <AFTER>   

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --service <SERVICE>  Also compare exact output paths, modes, and Blob identities for this service
      --json               Emit versioned JSON instead of human-readable output
      --resume-read-only   Reuse an existing exact --resume-dir without writing to it
  -h, --help               Print help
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
          Verify native source using independent packed repositories
      --capsule
          Save the original manifest and sealed source for offline comparison instead of a Project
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
      --paths-from <PATHS_FROM>
          Read a bounded UTF-8 file of literal mounted selectors, one per line
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Maximum input manifest bytes, default 1 MiB
      --resume-read-only
          Reuse an existing exact --resume-dir without writing to it
      --include-dependencies
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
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

