# `ravel branch`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
List branches, or create a branch at an exact revision without switching

Usage: ravel branch [OPTIONS] [NAME]

Arguments:
  [NAME]  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --from <FROM>                    An existing branch, tag:NAME, commit:FULL_ID, or @ for the current tip
      --json                           Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>  Logical object limit for the complete deep proof
      --limit <LIMIT>                  Return one live page of 1–1000 committed branches
      --after <AFTER>                  Start strictly after this exact name, even if it no longer exists
  -h, --help                           Print help
```

