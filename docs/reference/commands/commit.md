# `ravel commit`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Commit explicitly staged files to the active branch

Usage: ravel commit [OPTIONS] --message <MESSAGE>

Options:
      --at <AT>                        Directory from which to resolve repository and project context
  -m, --message <MESSAGE>              The commit message
      --author-name <AUTHOR_NAME>      Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --json                           Emit versioned JSON instead of human-readable output
      --author-email <AUTHOR_EMAIL>    Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
      --object-budget <OBJECT_BUDGET>  Logical object limit for the complete deep proof. Defaults to one million
  -h, --help                           Print help
```

