# `ravel link-record`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Commit an exact portable symbolic link on an inactive branch

Usage: ravel link-record [OPTIONS] --target <TARGET> --branch <BRANCH> --expect-native <EXPECT_NATIVE> --message <MESSAGE> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --target <TARGET>                Literal portable relative path to a committed ordinary file
      --branch <BRANCH>                
      --json                           Emit versioned JSON instead of human-readable output
      --expect-native <EXPECT_NATIVE>  
      --expect-absent                  Require a fresh link path
      --expect-link <EXPECT_LINK>      Replace only an existing Symlink carrying this exact native Blob
  -m, --message <MESSAGE>              
      --author-name <AUTHOR_NAME>      
      --author-email <AUTHOR_EMAIL>    
      --object-budget <OBJECT_BUDGET>  Bound the deep typed graph proof before inactive-branch publication
  -h, --help                           Print help
```

