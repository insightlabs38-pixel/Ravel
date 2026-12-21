# `ravel op`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Inspect or reverse a recorded repository operation

Usage: ravel op [OPTIONS] <COMMAND>

Commands:
  log     List recent successful operations
  show    Inspect a recorded operation
  undo    Create a compensating commit for an eligible active-tip operation
  redo    Restore the prior content by compensating for the specified undo
  resume  Finish an interrupted reversal
  abort   Cancel a reversal only before file application begins
  help    Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel op log`

```text
List recent successful operations

Usage: ravel op log [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel op show`

```text
Inspect a recorded operation

Usage: ravel op show [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel op undo`

```text
Create a compensating commit for an eligible active-tip operation

Usage: ravel op undo [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
      --json                         Emit versioned JSON instead of human-readable output
  -h, --help                         Print help
```


## `ravel op redo`

```text
Restore the prior content by compensating for the specified undo

Usage: ravel op redo [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --author-name <AUTHOR_NAME>    Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>  Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
      --json                         Emit versioned JSON instead of human-readable output
  -h, --help                         Print help
```


## `ravel op resume`

```text
Finish an interrupted reversal

Usage: ravel op resume [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel op abort`

```text
Cancel a reversal only before file application begins

Usage: ravel op abort [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

