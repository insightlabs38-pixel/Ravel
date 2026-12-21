# `ravel patch`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Export or stage a portable exact file delta without rewriting the worktree

Usage: ravel patch [OPTIONS] <COMMAND>

Commands:
  create                 Save exact file changes between two committed revisions
  slice                  Create an unregistered, editable copy of selected paths from one exact revision
  capture-slice          Turn edits in a slice into an exact native patch without staging or publishing
  project-slice          Send exact editable paths from several independently pinned Project components
  capture-project-slice  Capture a Project's changed slices offline as independent native patches
  check-project-set      Verify every pinned component patch against an exact recipient Project Snapshot
  prepare-project-set    Prepare one exact Project Snapshot from a portable patch set; do not move owner refs
  stage                  Verify and stage a patch against the exact active tip; leave files untouched
  help                   Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel patch create`

```text
Save exact file changes between two committed revisions

Usage: ravel patch create [OPTIONS] --from <FROM> --to <TO> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <FROM>
          
      --json
          Emit versioned JSON instead of human-readable output
      --to <TO>
          
      --into <INTO>
          
      --path <PATHS>
          Limit the patch to a literal file or directory; repeat for more paths
      --payload-byte-budget <PAYLOAD_BYTE_BUDGET>
          Maximum decoded replacement Blob bytes; defaults to 2 GiB
      --topology
          Include full explicit file/directory changes at selected roots
      --compact
          Wrap the same verified patch in one bounded compressed frame
  -h, --help
          Print help
```


## `ravel patch slice`

```text
Create an unregistered, editable copy of selected paths from one exact revision

Usage: ravel patch slice [OPTIONS] --from <FROM> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <FROM>
          
      --json
          Emit versioned JSON instead of human-readable output
      --path <PATH>
          
      --paths-from <PATHS_FROM>
          Read literal repository paths, one per line; "-" reads stdin
      --allow-missing
          Treat an absent selected path as one reserved new file under an existing directory
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Maximum manifest bytes (default one MiB)
      --into <INTO>
          
      --portable
          Include exact base metadata for capture without the original repository. Ancestor trees can reveal names outside the selection, but not their content
  -h, --help
          Print help
```


## `ravel patch capture-slice`

```text
Turn edits in a slice into an exact native patch without staging or publishing

Usage: ravel patch capture-slice [OPTIONS] --expect-slice <EXPECT_SLICE> --into <INTO> <SLICE>

Arguments:
  <SLICE>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --expect-slice <EXPECT_SLICE>  The exact selection ID printed when the slice was created
      --into <INTO>                  
      --json                         Emit versioned JSON instead of human-readable output
      --include-removals             Intentionally include deleted files from the recorded selection
      --compact                      
      --topology                     Explicitly capture file/directory changes as exact structural edits
      --offline                      Use the retained base witness without opening any source repository
  -h, --help                         Print help
```


## `ravel patch project-slice`

```text
Send exact editable paths from several independently pinned Project components

Usage: ravel patch project-slice [OPTIONS] --snapshot <SNAPSHOT> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --scope <SCOPE>
          Exact component name and relative path; repeat for more paths or components
      --paths-from <PATHS_FROM>
          Read literal Project-mounted paths, one per line; "-" reads stdin
      --allow-missing
          Treat an absent selected path as one reserved new file under an existing directory
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Maximum manifest bytes (default one MiB)
      --into <INTO>
          
  -h, --help
          Print help
```


## `ravel patch capture-project-slice`

```text
Capture a Project's changed slices offline as independent native patches

Usage: ravel patch capture-project-slice [OPTIONS] --expect-slice <EXPECT_SLICE> --into <INTO> <SLICE>

Arguments:
  <SLICE>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --expect-slice <EXPECT_SLICE>  
      --into <INTO>                  
      --json                         Emit versioned JSON instead of human-readable output
      --include-removals             
      --compact                      
      --topology                     Explicitly capture file/directory changes in the selected components
  -h, --help                         Print help
```


## `ravel patch check-project-set`

```text
Verify every pinned component patch against an exact recipient Project Snapshot

Usage: ravel patch check-project-set [OPTIONS] --expect-set <EXPECT_SET> --snapshot <SNAPSHOT> <DIRECTORY>

Arguments:
  <DIRECTORY>  

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --expect-set <EXPECT_SET>  
      --json                     Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>      
  -h, --help                     Print help
```


## `ravel patch prepare-project-set`

```text
Prepare one exact Project Snapshot from a portable patch set; do not move owner refs

Usage: ravel patch prepare-project-set [OPTIONS] --expect-set <EXPECT_SET> --expect <EXPECT> --message <MESSAGE> <DIRECTORY>

Arguments:
  <DIRECTORY>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-set <EXPECT_SET>
          
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --ref <REFERENCE>
          [default: main]
  -m, --message <MESSAGE>
          
      --author-name <AUTHOR_NAME>
          
      --author-email <AUTHOR_EMAIL>
          
      --payload-byte-budget <PAYLOAD_BYTE_BUDGET>
          Total decoded replacement bytes across all component patches; defaults to 2 GiB
      --retarget
          Carry checked edits to a proven descendant with matching exact preimages
  -h, --help
          Print help
```


## `ravel patch stage`

```text
Verify and stage a patch against the exact active tip; leave files untouched

Usage: ravel patch stage [OPTIONS] --expect <EXPECT> <FILE>

Arguments:
  <FILE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --check
          Verify the patch and preimages without changing the index or object pool
      --json
          Emit versioned JSON instead of human-readable output
      --selected-only
          Validate selected immutable paths without scanning all unrelated trees
      --expect-patch <EXPECT_PATCH>
          Require this independently received logical patch identity
      --payload-byte-budget <PAYLOAD_BYTE_BUDGET>
          Maximum decoded replacement Blob bytes; defaults to 2 GiB
  -h, --help
          Print help
```

