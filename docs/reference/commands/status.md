# `ravel status`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Compare the current commit, staged index, and working tree

Usage: ravel status [OPTIONS]

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --tracked-only
          Compare tracked paths only; skip discovering untracked files
      --ignored
          Report paths hidden by the root .ravelignore, without walking ignored directories
      --json
          Emit versioned JSON instead of human-readable output
      --path <PATHS>
          Inspect only these exact paths or literal directory prefixes
      --paths-from <PATHS_FROM>
          Read a UTF-8 manifest of literal paths, one per line; "-" reads stdin
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Admit this many manifest bytes (default: 1048576)
  -h, --help
          Print help
```

