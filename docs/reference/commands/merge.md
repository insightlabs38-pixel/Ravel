# `ravel merge`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Merge a commit or recover a pending merge

Usage: ravel merge [OPTIONS] <TARGET|--pending|--continue|--abort|--ours <OURS>|--theirs <THEIRS>|--base <BASE>|--resolve-file <RESOLVE_FILE>|--resolve-json <RESOLVE_JSON>|--resolve-toml <RESOLVE_TOML>|--resolve-pipeline <RESOLVE_PIPELINE>|--render <RENDER>>

Arguments:
  [TARGET]  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --preview
          Inspect what would merge without creating a draft or publishing files
      --json
          Emit versioned JSON instead of human-readable output
      --pending
          Inspect conflicts and recorded choices, or a prepared file transition
      --continue
          Continue a resolved draft or finish a prepared file transition
      --abort
          Abort a conflict draft or a merge that has not begun file application
      --ours <OURS>
          Resolve a path to the active side, including its absence
      --theirs <THEIRS>
          Resolve a path to the selected revision's side
      --base <BASE>
          Resolve a path to the common ancestor's version
      --resolve-json <RESOLVE_JSON>
          Record clean structural JSON plans for selected conflict paths (repeatable)
      --resolve-toml <RESOLVE_TOML>
          Resolve these exact pending paths by merging committed TOML values without reformatting
      --array-pointer <ARRAY_POINTER>
          Explicit JSON pointer for an ordered array on each selected JSON conflict path
      --array-key <ARRAY_KEY>
          A unique string property that identifies each row
      --resolve-pipeline <RESOLVE_PIPELINE>
          Record a clean typed pipeline merge for one exact pending conflict path
      --resolve-file <RESOLVE_FILE>
          Record an edited regular-file resolution without altering the worktree. Without --using, the resolution is read from the working file itself
      --render <RENDER>
          Render a pending text conflict without writing worktree files
      --allow-markers
          Deliberately allow conflict marker text in a supplied resolution
      --using <USING>
          Read the resolution bytes from this separate ordinary file instead of the working file
      --executable
          Give the recorded resolution executable mode instead of regular mode
  -m, --message <MESSAGE>
          Message for the merge commit
      --author-name <AUTHOR_NAME>
          Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>
          Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help
          Print help
```

