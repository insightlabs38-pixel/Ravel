# `ravel blame`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Attribute exact committed lines along this path's first-parent history

Usage: ravel blame [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>         Directory from which to resolve repository and project context
      --from <FROM>     [default: @]
      --json            Emit versioned JSON instead of human-readable output
      --limit <LIMIT>   [default: 512]
      --follow-renames  Follow only unique, verified byte-and-mode exact renames
  -h, --help            Print help
```

