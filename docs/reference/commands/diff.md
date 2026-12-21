# `ravel diff`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Compare working, staged, or committed files

Usage: ravel diff [OPTIONS]

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --staged
          Compare the staged index with the current commit instead of the working tree
      --from <FROM>
          Compare two committed revisions: the older side (requires --to)
      --json
          Emit versioned JSON instead of human-readable output
      --to <TO>
          Compare two committed revisions: the newer side (requires --from)
      --stat
          Print per-file statistics without individual changed lines
      --name-only
          List changed committed paths only, without opening Blob payloads
      --path <PATHS>
          Include only these literal paths or directory prefixes
      --paths-from <PATHS_FROM>
          Read literal path names from a UTF-8 manifest; "-" reads stdin
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Admit this many manifest bytes (default: 1048576)
  -h, --help
          Print help
```

