# `ravel rebase`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Replay an exact linear range onto a new base and update only the active branch

Usage: ravel rebase [OPTIONS] <--base <BASE>|--continue|--abort|--pending>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --base <BASE>
          Excluded first-parent ancestor of the active branch tip
      --json
          Emit versioned JSON instead of human-readable output
      --onto <ONTO>
          Exact revision that will become the rewritten range's parent
      --committer-name <COMMITTER_NAME>
          
      --committer-email <COMMITTER_EMAIL>
          
      --resolve <CHOICES>
          Resolve an exact conflict with SOURCE_ID:PATH=ours|theirs|base
      --continue
          
      --abort
          
      --pending
          
  -h, --help
          Print help
```

