# `ravel replay-stack`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Rebase a linear history into a new inactive branch, leaving existing refs and files intact

Usage: ravel replay-stack [OPTIONS] --base <BASE> --source <SOURCE> --onto <ONTO> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --base <BASE>
          
      --json
          Emit versioned JSON instead of human-readable output
      --source <SOURCE>
          
      --onto <ONTO>
          
      --into <INTO>
          
      --committer-name <COMMITTER_NAME>
          Committer name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --committer-email <COMMITTER_EMAIL>
          Committer email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
      --resolve <CHOICES>
          Resolve an exact conflict with SOURCE_ID:PATH=ours|theirs|base
  -h, --help
          Print help
```

