# `ravel show`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Inspect a verified commit or tag and optionally summarize its changes

Usage: ravel show [OPTIONS] [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --stat     Also summarize the paths this commit changes against its first parent
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

