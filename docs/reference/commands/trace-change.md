# `ravel trace-change`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Trace an exact edit or its revert across branches and tags

Usage: ravel trace-change [OPTIONS] <REVISION>

Arguments:
  <REVISION>  The Commit whose change to trace (its difference from its first parent)

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --head <REVISION>  A history to report on; repeatable. Defaults to every branch and tag
      --json             Emit versioned JSON instead of human-readable output
      --relocated        Also report path-free copies of substantial hunks (moved or vendored files). Computes a patch identity for every examined Commit
      --plan             For each head without the whole change, preview an exact in-memory replay onto it: clean, conflicted, or already present. Writes nothing
      --budget <BUDGET>  Distinct Commits the trace may examine [default: 200000]
  -h, --help             Print help
```

