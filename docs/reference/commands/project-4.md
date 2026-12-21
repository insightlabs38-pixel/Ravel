# `ravel project`, part 4

[All `project` reference sections](project.md)

## `ravel project restore`

```text
Verify a Project bundle and restore it into a new directory

Usage: ravel project restore [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --into <INTO>                    
      --json                           Emit versioned JSON instead of human-readable output
      --reference <REFERENCE>          [default: main]
      --byte-budget <BYTE_BUDGET>      Independently admit this many decoded native object bytes
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across the full archive (default: one million)
      --packed                         Use independent verified Blob packs instead of loose restores
  -h, --help                           Print help
```


## `ravel project component`

```text
Manage Project-local membership and machine bindings

Usage: ravel project component [OPTIONS] <COMMAND>

Commands:
  list    
  add     
  remove  
  bind    
  help    Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component list`

```text
Usage: ravel project component list [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component add`

```text
Usage: ravel project component add [OPTIONS] --repo <REPO> --mount <MOUNT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --repo <REPO>          
      --json                 Emit versioned JSON instead of human-readable output
      --mount <MOUNT>        
      --role <ROLE>          [default: source]
      --requires <REQUIRES>  
  -h, --help                 Print help
```


## `ravel project component remove`

```text
Usage: ravel project component remove [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project component bind`

```text
Usage: ravel project component bind [OPTIONS] --repo <REPO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --repo <REPO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```

