# `ravel log`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Show first-parent history, or walk all parents of a selected revision

Usage: ravel log [OPTIONS]

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --limit <LIMIT>              [default: 20]
      --from <FROM>                Start from this revision instead of the current commit
      --json                       Emit versioned JSON instead of human-readable output
      --path <PATH>                Show only commits that change this exact path
      --all-parents                Walk every parent in topological order instead of first-parent history
      --scan-budget <SCAN_BUDGET>  Page first-parent history after inspecting this many commits, even if no rows match
  -h, --help                       Print help
```

