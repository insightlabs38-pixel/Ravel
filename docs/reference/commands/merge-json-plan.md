# `ravel merge-json-plan`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Preview a conservative three-way merge of one committed JSON file

Usage: ravel merge-json-plan [OPTIONS] --base <BASE> --ours <OURS> --theirs <THEIRS> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --base <BASE>                    
      --json                           Emit versioned JSON instead of human-readable output
      --ours <OURS>                    
      --theirs <THEIRS>                
      --array-pointer <ARRAY_POINTER>  Explicit JSON pointer for an ordered array; empty means the whole file
      --array-key <ARRAY_KEY>          A unique string property that identifies each row
  -h, --help                           Print help
```

