# `ravel cherry-pick`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Replay one clean commit delta, or recover its exact prepared operation

Usage: ravel cherry-pick [OPTIONS] <SOURCE|--continue|--abort|--pending>

Arguments:
  [SOURCE]  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --mainline <MAINLINE>
          For a merge commit, replay its delta against this parent (1 = first)
      --committer-name <COMMITTER_NAME>
          Committer name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --json
          Emit versioned JSON instead of human-readable output
      --committer-email <COMMITTER_EMAIL>
          Committer email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
      --resolve <CHOICES>
          Choose an exact conflicting path with PATH=ours|theirs|base; repeat for every conflict
      --continue
          Finish the prepared operation after every conflict has a recorded choice
      --abort
          Abandon the prepared operation before it changes any working file
      --pending
          Show the prepared operation, its conflicts and recorded choices
  -h, --help
          Print help
```

