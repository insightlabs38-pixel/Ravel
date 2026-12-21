# `ravel tag`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
List, inspect or create immutable tags. Use tag:NAME to select a revision

Usage: ravel tag [OPTIONS] [NAME]

Arguments:
  [NAME]  Omit to list tags instead of creating one

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --show <SHOW>                    Inspect one verified tag without creating or moving it
      --extract <EXTRACT>              Restore a tagged Blob or Tree into a new path; never change a ref
      --json                           Emit versioned JSON instead of human-readable output
      --into <INTO>                    
      --limit <LIMIT>                  Return a page of up to 1000 tags in exact name order
      --after <AFTER>                  Start strictly after this name, even if it does not exist
      --target <TARGET>                
      --object-budget <OBJECT_BUDGET>  Logical object limit for complete target verification
  -m, --message <MESSAGE>              Create an annotated tag instead of a lightweight tag
      --author-name <AUTHOR_NAME>      Author name; defaults to the RAVEL_AUTHOR_NAME environment variable
      --author-email <AUTHOR_EMAIL>    Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable
  -h, --help                           Print help
```

