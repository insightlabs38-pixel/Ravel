# `ravel project`, part 4

[All `project` reference sections](project.md)

## `ravel project frame-bundle`

```text
Reframe an exact raw Project bundle for selective file recovery

Usage: ravel project frame-bundle [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  Existing raw or family-framed Project archive, according to the command

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          Write to a new archive path without replacing an existing file
      --byte-budget <BYTE_BUDGET>
          Admit this many exact decoded native object bytes
      --json
          Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>
          Bound the number of typed records in the complete archive
      --directory-budget <DIRECTORY_BUDGET>
          Limit the decoded frame directory independently of payload admission
      --reconstruction-metadata <RECONSTRUCTION_METADATA>
          Bound retained reconstruction index and verifier metadata
      --placement-work <PLACEMENT_WORK>
          Bound path-discovery work before writing the new representation
  -h, --help
          Print help
```


## `ravel project unframe-bundle`

```text
Reconstruct and deep-check the exact canonical Project bundle

Usage: ravel project unframe-bundle [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  Existing raw or family-framed Project archive, according to the command

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          Write to a new archive path without replacing an existing file
      --byte-budget <BYTE_BUDGET>
          Admit this many exact decoded native object bytes
      --json
          Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>
          Bound the number of typed records in the complete archive
      --directory-budget <DIRECTORY_BUDGET>
          Limit the decoded frame directory independently of payload admission
      --reconstruction-metadata <RECONSTRUCTION_METADATA>
          Bound retained reconstruction index and verifier metadata
  -h, --help
          Print help
```


## `ravel project bundle`

```text
Export a published Snapshot and its complete portable ancestor closure

Usage: ravel project bundle [OPTIONS] --into <INTO> [SNAPSHOT]

Arguments:
  [SNAPSHOT]  [default: main]

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --into <INTO>                    
      --compact                        Use the original single-frame compact representation for compatibility
      --json                           Emit versioned JSON instead of human-readable output
      --raw                            Keep the original uncompressed wire format instead of selecting automatically
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across the full archive (default: one million)
  -h, --help                           Print help
```


## `ravel project bundle-refs`

```text
Export all or selected published refs and their exact ancestor closure

Usage: ravel project bundle-refs [OPTIONS] --into <INTO>

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --primary <PRIMARY>              [default: main]
      --include-ref <REFS>             Exact published name to include; repeat and include the primary
      --json                           Emit versioned JSON instead of human-readable output
      --into <INTO>                    
      --compact                        Use the original single-frame compact representation for compatibility
      --raw                            Keep the original uncompressed wire format instead of selecting automatically
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across the full archive (default: one million)
  -h, --help                           Print help
```


## `ravel project verify-bundle-refs`

```text
Deep-check a multi-ref Project archive or thin increment in disposable scratch

Usage: ravel project verify-bundle-refs [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --base <BASE>
          When INPUT is a thin increment, supply its exact base backup
      --json
          Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>
          
      --byte-budget <BYTE_BUDGET>
          Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>
          Maximum typed objects across the full archive (default: one million)
      --packed
          Use independent verified Blob packs instead of loose restores
      --base-byte-budget <BASE_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the base archive
      --target-byte-budget <TARGET_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the exact target
      --base-object-budget <BASE_OBJECT_BUDGET>
          Independently bound typed objects in the exact input backup
      --target-object-budget <TARGET_OBJECT_BUDGET>
          Independently bound typed objects in the reconstructed target archive
  -h, --help
          Print help
```


## `ravel project restore-refs`

```text
Restore every published ref from a multi-ref backup into a new directory

Usage: ravel project restore-refs [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --base <BASE>
          When INPUT is a thin increment, supply its exact base backup
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --byte-budget <BYTE_BUDGET>
          Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>
          Maximum typed objects across the full archive (default: one million)
      --packed
          Use independent verified Blob packs instead of loose restores
      --base-byte-budget <BASE_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the base archive
      --target-byte-budget <TARGET_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the exact target
      --base-object-budget <BASE_OBJECT_BUDGET>
          Independently bound typed objects in the exact input backup
      --target-object-budget <TARGET_OBJECT_BUDGET>
          Independently bound typed objects in the reconstructed target archive
  -h, --help
          Print help
```


## `ravel project bundle-delta`

```text
Write a compact increment from two exact multi-ref Project backup files

Usage: ravel project bundle-delta [OPTIONS] --into <INTO> <BASE> <TARGET>

Arguments:
  <BASE>    
  <TARGET>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --base-byte-budget <BASE_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the base archive
      --json
          Emit versioned JSON instead of human-readable output
      --target-byte-budget <TARGET_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the exact target
      --base-object-budget <BASE_OBJECT_BUDGET>
          Independently bound typed objects in the exact input backup
      --target-object-budget <TARGET_OBJECT_BUDGET>
          Independently bound typed objects in the reconstructed target archive
  -h, --help
          Print help
```


## `ravel project bundle-delta-live`

```text
Export a thin increment directly from this Project's published refs

Usage: ravel project bundle-delta-live [OPTIONS] --into <INTO> <BASE>

Arguments:
  <BASE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --primary <PRIMARY>
          [default: main]
      --include-ref <REFS>
          Exact published name to include; repeat and include the primary
      --json
          Emit versioned JSON instead of human-readable output
      --into <INTO>
          
      --base-byte-budget <BASE_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the base archive
      --target-byte-budget <TARGET_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the exact target
      --base-object-budget <BASE_OBJECT_BUDGET>
          Independently bound typed objects in the exact input backup
      --target-object-budget <TARGET_OBJECT_BUDGET>
          Independently bound typed objects in the reconstructed target archive
  -h, --help
          Print help
```


## `ravel project expand-bundle`

```text
Reconstruct an exact full backup file from its base and increment

Usage: ravel project expand-bundle [OPTIONS] --into <INTO> <BASE> <DELTA>

Arguments:
  <BASE>   
  <DELTA>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --base-byte-budget <BASE_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the base archive
      --json
          Emit versioned JSON instead of human-readable output
      --target-byte-budget <TARGET_BYTE_BUDGET>
          Independently admit this many decoded object bytes from the exact target
      --base-object-budget <BASE_OBJECT_BUDGET>
          Independently bound typed objects in the exact input backup
      --target-object-budget <TARGET_OBJECT_BUDGET>
          Independently bound typed objects in the reconstructed target archive
  -h, --help
          Print help
```


## `ravel project verify-bundle`

```text
Deep-check a portable Project archive without keeping a restored workspace

Usage: ravel project verify-bundle [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --scratch <SCRATCH>              
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded native object bytes
      --json                           Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across the full archive (default: one million)
      --packed                         Use independent verified Blob packs instead of loose restores
  -h, --help                           Print help
```


## `ravel project restore`

```text
Verify a Project bundle and restore it into a new directory

Usage: ravel project restore [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --into <INTO>                    
      --json                           Emit versioned JSON instead of human-readable output
      --reference <REFERENCE>          [default: main]
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across the full archive (default: one million)
      --packed                         Use independent verified Blob packs instead of loose restores
  -h, --help                           Print help
```


## `ravel project component`

```text
Manage Project-local membership and machine bindings

Usage: ravel project component [OPTIONS] <COMMAND>

Commands:
  list    List the manifest's components and this machine's repository bindings
  add     Add a component to the manifest and bind it to a local repository
  remove  Remove a component no other component requires; published Snapshots keep their pins
  bind    Rebind an existing component to a local repository on this machine
  help    Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component list`

```text
List the manifest's components and this machine's repository bindings

Usage: ravel project component list [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component add`

```text
Add a component to the manifest and bind it to a local repository

Usage: ravel project component add [OPTIONS] --repo <REPO> --mount <MOUNT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --repo <REPO>          Local native repository to bind as this component on this machine
      --json                 Emit versioned JSON instead of human-readable output
      --mount <MOUNT>        Relative directory where the component appears in composed Project trees
      --role <ROLE>          [default: source]
      --requires <REQUIRES>  Name of another component this one depends on; repeat as needed
  -h, --help                 Print help
```


## `ravel project component remove`

```text
Remove a component no other component requires; published Snapshots keep their pins

Usage: ravel project component remove [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component bind`

```text
Rebind an existing component to a local repository on this machine

Usage: ravel project component bind [OPTIONS] --repo <REPO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --repo <REPO>  Local native repository to bind
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```

