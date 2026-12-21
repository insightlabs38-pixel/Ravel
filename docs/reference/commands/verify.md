# `ravel verify`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Verify reachable repository metadata and Blob envelopes or bytes

Usage: ravel verify [OPTIONS]

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --deep                           Also rehash every reachable Blob's bytes, not only their envelopes
      --json                           Emit versioned JSON instead of human-readable output
      --revision <REVISION>            Check one resolved Commit rather than the entire repository's retained roots
      --tree-only                      Check the selected tree and its Blobs, not parent commits or older trees
      --expect-commit <EXPECT_COMMIT>  Refuse when a selector no longer resolves to this exact native Commit
      --object-budget <OBJECT_BUDGET>  Maximum typed graph work before refusal (default: one million objects)
  -h, --help                           Print help
```

