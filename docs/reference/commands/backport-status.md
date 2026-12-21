# `ravel backport-status`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Classify upstream edits as copied, contained, reverted, partial or missing

Usage: ravel backport-status [OPTIONS] --upstream <UPSTREAM>

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --upstream <UPSTREAM>  History whose changes should have reached the release (for example main)
      --json                 Emit versioned JSON instead of human-readable output
      --release <RELEASE>    Release history to check [default: @]
      --only <ONLY>          Show only rows with these statuses (copied, contained, reverted, partial, missing)
      --plan                 Preview an in-memory replay of each Commit that is not fully present
      --series               Preview a parent-first prefix of missing or partial changes. Stop at the first conflict
      --budget <BUDGET>      Distinct Commits both sides may load together [default: 50000]
  -h, --help                 Print help
```

