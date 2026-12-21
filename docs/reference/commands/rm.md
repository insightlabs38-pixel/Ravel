# `ravel rm`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Stage removal of clean tracked files; --cached keeps working files

Usage: ravel rm [OPTIONS] <PATHS>...

Arguments:
  <PATHS>...  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --cached   Remove only from the staged index; do not change the worktree
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

