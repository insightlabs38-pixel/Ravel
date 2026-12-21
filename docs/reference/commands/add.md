# `ravel add`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Stage exact files or recursively scan selected paths

Usage: ravel add [OPTIONS] <PATHS>...

Arguments:
  <PATHS>...  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --recursive
          Allow directory scopes alongside explicit files; use "." for the root
      --include-deletions
          Also stage missing tracked files within the named directory scopes
      --json
          Emit versioned JSON instead of human-readable output
      --safe-links
          Also stage portable symbolic links without following them (Linux and macOS)
      --discovery-entries <DISCOVERY_ENTRIES>
          Maximum directory entries visited by recursive staging (default: 262144)
      --discovery-path-bytes <DISCOVERY_PATH_BYTES>
          Maximum total bytes of visited path names (default: 33554432)
  -h, --help
          Print help
```

