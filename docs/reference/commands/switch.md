# `ravel switch`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Switch branches or recover an interrupted worktree transition

Usage: ravel switch [OPTIONS] <BRANCH|--pending|--resume|--abort-prepared|--cleanup <CLEANUP>>

Arguments:
  [BRANCH]  Destination branch

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --pending            Show the pending switch and whether file changes have begun
      --json               Emit versioned JSON instead of human-readable output
      --resume             Finish the pending switch without overwriting unexpected files
      --abort-prepared     Cancel a pending switch that has not begun to change files
      --cleanup <CLEANUP>  Retry private cleanup for a completed switch
  -h, --help               Print help
```

