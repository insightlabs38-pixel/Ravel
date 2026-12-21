# `ravel restore`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Recreate a missing ordinary file or checked committed link without overwriting

Usage: ravel restore [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --from <FROM>          Take the committed file from this branch instead of the active one
      --json                 Emit versioned JSON instead of human-readable output
      --revision <REVISION>  Take the file from this exact Commit, tag or typed revision
      --from-index           Recreate the exact staged view instead of taking only committed bytes
  -h, --help                 Print help
```

