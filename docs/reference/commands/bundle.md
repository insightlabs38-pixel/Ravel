# `ravel bundle`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Exchange a native commit and its complete closure

Usage: ravel bundle [OPTIONS] <COMMAND>

Commands:
  write         Export one exact native commit and its complete reachable history
  receive       Receive verified objects on a new inactive branch
  verify        Deep-check a full backup by restoring it in disposable scratch
  write-refs    Write the exact named branches and tags to an independent recovery archive
  inspect-refs  Inspect declared named refs, roles and counts without verifying the payload
  check-refs    Check a full named-ref archive's bytes and graph without materializing a repository
  restore-refs  Restore an archive's repository identity, branch names and tags
  verify-refs   Rehearse restoring every archived native ref in disposable scratch
  restore       Restore a native bundle into a fresh repository
  help          Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel bundle write`

```text
Export one exact native commit and its complete reachable history

Usage: ravel bundle write [OPTIONS] --into <INTO> [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --base <BASE>  
      --json         Emit versioned JSON instead of human-readable output
      --compact      Wrap the verified native bundle in one bounded compressed frame
  -h, --help         Print help
```


## `ravel bundle receive`

```text
Receive verified objects on a new inactive branch

Usage: ravel bundle receive [OPTIONS] --branch <BRANCH> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            
      --expect-base <EXPECT_BASE>  
      --json                       Emit versioned JSON instead of human-readable output
  -h, --help                       Print help
```


## `ravel bundle verify`

```text
Deep-check a full backup by restoring it in disposable scratch

Usage: ravel bundle verify [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --scratch <SCRATCH>  
      --base <BASE>        Full backup at the root of an incremental chain
      --json               Emit versioned JSON instead of human-readable output
      --then <THEN>        Later increments in the exact order they will be restored
  -h, --help               Print help
```


## `ravel bundle write-refs`

```text
Write the exact named branches and tags to an independent recovery archive

Usage: ravel bundle write-refs [OPTIONS] --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --compact
          Reuse the bounded compressed frame for the named-ref archive
      --json
          Emit versioned JSON instead of human-readable output
      --branch <BRANCHES>
          Include only these exact branches rather than the complete ref set
      --tag <TAGS>
          Also retain this exact tag in a selected archive
      --archive-default <ARCHIVE_DEFAULT>
          Default branch in the partial archive when the original is omitted
      --archive-active <ARCHIVE_ACTIVE>
          Active branch in the partial archive when the original is omitted
      --byte-budget <BYTE_BUDGET>
          Independently admit this many decoded object bytes (default 2 GiB)
      --ref-budget <REF_BUDGET>
          Independently admit this many named refs (default 8,192)
      --object-budget <OBJECT_BUDGET>
          Independently admit this many typed objects (default one million)
  -h, --help
          Print help
```


## `ravel bundle inspect-refs`

```text
Inspect declared named refs, roles and counts without verifying the payload

Usage: ravel bundle inspect-refs [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --ref-budget <REF_BUDGET>  Inspect wider declared ref sets than the default 8,192
      --json                     Emit versioned JSON instead of human-readable output
  -h, --help                     Print help
```


## `ravel bundle check-refs`

```text
Check a full named-ref archive's bytes and graph without materializing a repository

Usage: ravel bundle check-refs [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --byte-budget <BYTE_BUDGET>
          Bound decoded record bytes (default 2 GiB)
      --json
          Emit versioned JSON instead of human-readable output
      --ref-budget <REF_BUDGET>
          Bound canonical ref rows (default 8,192)
      --object-budget <OBJECT_BUDGET>
          Bound available typed records and graph work
      --metadata-budget <METADATA_BUDGET>
          Bound retained record metadata, excluding the header and typed index
  -h, --help
          Print help
```


## `ravel bundle restore-refs`

```text
Restore an archive's repository identity, branch names and tags

Usage: ravel bundle restore-refs [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --into <INTO>                    
      --json                           Emit versioned JSON instead of human-readable output
      --packed                         Keep the exact restored branch and tag histories in a verified Blob pack
      --checkout                       Materialize the archived active branch into the new editable repository
      --checkout-safe-links            Preserve checked relative symbolic links in this fresh checkout
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded object bytes (default 2 GiB)
      --ref-budget <REF_BUDGET>        Independently admit this many named refs (default 8,192)
      --object-budget <OBJECT_BUDGET>  Independently admit this many typed objects (default one million)
  -h, --help                           Print help
```


## `ravel bundle verify-refs`

```text
Rehearse restoring every archived native ref in disposable scratch

Usage: ravel bundle verify-refs [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --packed                         Verify through an independently restored packed pool in scratch
      --json                           Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>              
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded object bytes (default 2 GiB)
      --ref-budget <REF_BUDGET>        Independently admit this many named refs (default 8,192)
      --object-budget <OBJECT_BUDGET>  Independently admit this many typed objects (default one million)
  -h, --help                           Print help
```


## `ravel bundle restore`

```text
Restore a native bundle into a fresh repository

Usage: ravel bundle restore [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --json         Emit versioned JSON instead of human-readable output
      --packed       Publish a fresh verified repository with packed-only restored Blob records
  -h, --help         Print help
```

