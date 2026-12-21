# `ravel change`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Manage stable logical Changes independently of the staged index

Usage: ravel change [OPTIONS] <COMMAND>

Commands:
  create   Create a named logical Change at an exact base commit
  revise   Capture selected worktree paths directly, without touching the index
  hunks    Show exact selectable text hunks in a frozen Change revision
  split    Derive two new Changes from exact file paths or selected text hunks
  combine  Combine frozen Changes at the same exact base without changing ordinary refs
  restack  Replay a frozen Change onto a descendant base as a new Change
  source   Explain the checked source revision of a derived Change, if present
  show     Inspect the current immutable revision of one Change
  log      List retained revisions, newest first
  list     List named Changes
  rename   Rename a Change without changing its identity or revisions
  review   Record a local review for the exact current revision
  reviews  Show current or historical exact-revision decisions
  compare  Compare two immutable revisions in one logical Change
  help     Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel change create`

```text
Create a named logical Change at an exact base commit

Usage: ravel change create [OPTIONS] --description <DESCRIPTION> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --description <DESCRIPTION>  Human description of the logical Change
      --from <FROM>                [default: @]
      --json                       Emit versioned JSON instead of human-readable output
  -h, --help                       Print help
```


## `ravel change revise`

```text
Capture selected worktree paths directly, without touching the index

Usage: ravel change revise [OPTIONS] --message <MESSAGE> <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --path <PATH>                  Capture this working file into the new revision; repeat as needed
      --json                         Emit versioned JSON instead of human-readable output
      --remove <REMOVE>              Record this path as removed in the new revision; repeat as needed
      --expect <EXPECT>              Refuse unless the Change's current revision is still this exact ID
  -m, --message <MESSAGE>            Message for the new revision
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                         Print help
```


## `ravel change hunks`

```text
Show exact selectable text hunks in a frozen Change revision

Usage: ravel change hunks [OPTIONS] <REVISION> <PATH>

Arguments:
  <REVISION>  
  <PATH>      

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel change split`

```text
Derive two new Changes from exact file paths or selected text hunks

Usage: ravel change split [OPTIONS] --revision <REVISION> --first <FIRST> --remainder <REMAINDER> <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --revision <REVISION>          
      --first <FIRST>                
      --json                         Emit versioned JSON instead of human-readable output
      --remainder <REMAINDER>        
      --path <PATH>                  
      --hunk-file <HUNK_FILE>        One changed UTF-8 file to partition by its exact hunk IDs
      --hunk <HUNK>                  Exact ID shown by change hunks; repeat to select more than one
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                         Print help
```


## `ravel change combine`

```text
Combine frozen Changes at the same exact base without changing ordinary refs

Usage: ravel change combine [OPTIONS] --into <INTO> <LEFT> <RIGHT>

Arguments:
  <LEFT>   
  <RIGHT>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --into <INTO>                  
      --json                         Emit versioned JSON instead of human-readable output
      --merge-content                Allow the shared three-way planner to combine non-overlapping edits within a file
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                         Print help
```


## `ravel change restack`

```text
Replay a frozen Change onto a descendant base as a new Change

Usage: ravel change restack [OPTIONS] --onto <ONTO> --into <INTO> <REVISION>

Arguments:
  <REVISION>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --onto <ONTO>                  
      --into <INTO>                  
      --json                         Emit versioned JSON instead of human-readable output
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                         Print help
```


## `ravel change source`

```text
Explain the checked source revision of a derived Change, if present

Usage: ravel change source [OPTIONS] <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel change show`

```text
Inspect the current immutable revision of one Change

Usage: ravel change show [OPTIONS] <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel change log`

```text
List retained revisions, newest first

Usage: ravel change log [OPTIONS] <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel change list`

```text
List named Changes

Usage: ravel change list [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel change rename`

```text
Rename a Change without changing its identity or revisions

Usage: ravel change rename [OPTIONS] <CHANGE> <NAME>

Arguments:
  <CHANGE>  
  <NAME>    

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel change review`

```text
Record a local review for the exact current revision

Usage: ravel change review [OPTIONS] --revision <REVISION> --reviewer <REVIEWER> --decision <DECISION> <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --revision <REVISION>  
      --json                 Emit versioned JSON instead of human-readable output
      --reviewer <REVIEWER>  
      --decision <DECISION>  
      --reason <REASON>      [default: ]
  -h, --help                 Print help
```


## `ravel change reviews`

```text
Show current or historical exact-revision decisions

Usage: ravel change reviews [OPTIONS] <CHANGE>

Arguments:
  <CHANGE>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --revision <REVISION>  
      --json                 Emit versioned JSON instead of human-readable output
  -h, --help                 Print help
```


## `ravel change compare`

```text
Compare two immutable revisions in one logical Change

Usage: ravel change compare [OPTIONS] <LEFT> <RIGHT>

Arguments:
  <LEFT>   
  <RIGHT>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --patch    Compare the proposed changes by patch identity instead of their trees, so a rebased or restacked copy reads as the same patch. The two revisions may belong to different Changes
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

