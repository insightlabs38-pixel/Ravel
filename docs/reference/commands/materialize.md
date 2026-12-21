# `ravel materialize`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Write verified immutable revision files into a new directory

Usage: ravel materialize [OPTIONS] --into <INTO> [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --into <INTO>    New directory to create; an existing path is never overwritten
      --json           Emit versioned JSON instead of human-readable output
      --path <PATHS>   Select exact root-relative files or directories; repeat as needed
      --safe-links     Preserve bounded in-export symbolic links in a fresh Linux or macOS directory
      --literal-links  Export stored link target bytes as ordinary files; never create or follow links
      --exact-case     Preserve case-distinct ordinary files in a fresh directory when the receiver can represent them
  -h, --help           Print help
```

