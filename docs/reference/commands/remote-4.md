# `ravel remote`, part 4

[All `remote` reference sections](remote.md)

## `ravel remote fetch`

```text
Receive into a new inactive tracking branch without editing files

Usage: ravel remote fetch [OPTIONS] --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --into <INTO>                
      --json                       Emit versioned JSON instead of human-readable output
      --base <BASE>                
      --expect-head <EXPECT_HEAD>  Refuse if the named ref no longer points to this exact Commit
      --byte-budget <BYTE_BUDGET>  Admit this many decoded filesystem transfer bytes instead of 2 GiB
  -h, --help                       Print help
```


## `ravel remote clone`

```text
Restore and verify a working clone into a fresh location

Usage: ravel remote clone [OPTIONS] --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse if the named ref no longer points to this exact Commit
      --json                       Emit versioned JSON instead of human-readable output
      --into <INTO>                
      --packed                     Publish a fresh packed layout that requires the packed repository reader
      --byte-budget <BYTE_BUDGET>  Admit this many decoded local transfer bytes instead of the usual 2 GiB
      --no-checkout                Verify and publish repository history without materializing working files
      --reuse-pack                 Copy an exact verified source pack instead of encoding it a second time when possible
  -h, --help                       Print help
```


## `ravel remote export-paths`

```text
Export exact selected paths without cloning repository history

Usage: ravel remote export-paths [OPTIONS] --select <PATHS> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse if the named ref no longer points to this exact Commit
      --json                       Emit versioned JSON instead of human-readable output
      --select <PATHS>             
      --into <INTO>                
  -h, --help                       Print help
```


## `ravel remote pull`

```text
Apply a guarded fast-forward to the active worktree

Usage: ravel remote pull [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --branch <BRANCH>            [default: main]
      --expect-head <EXPECT_HEAD>  Refuse before fetching or changing the worktree if this ref advanced
      --json                       Emit versioned JSON instead of human-readable output
      --byte-budget <BYTE_BUDGET>  Admit this many decoded filesystem transfer bytes instead of 2 GiB
  -h, --help                       Print help
```

