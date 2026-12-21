# `ravel dev`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Manage explicitly trusted multi-service development environments

Usage: ravel dev [OPTIONS] <COMMAND>

Commands:
  validate  Validate a strict service definition without contacting Docker
  up        Start an explicitly trusted local Docker Compose environment
  down      Stop services and preserve the last combined logs
  status    
  logs      
  port      
  restart   
  shell     Open a shell inside a named service, optionally with an explicit argv
  help      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev validate`

```text
Validate a strict service definition without contacting Docker

Usage: ravel dev validate [OPTIONS] <FILE>

Arguments:
  <FILE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --revision <REVISION>
          Read this tracked repository path from an immutable Commit
      --json
          Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>
          Read this tracked component path from a published Project Snapshot
      --component <COMPONENT>
          Name of the component containing the definition
      --resource-budget <RESOURCE_BUDGET>
          Check an aggregate compute budget without contacting Docker
  -h, --help
          Print help
```


## `ravel dev up`

```text
Start an explicitly trusted local Docker Compose environment

Usage: ravel dev up [OPTIONS] <NAME> <FILE>

Arguments:
  <NAME>  
  <FILE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --revision <REVISION>
          Read this tracked repository path from an immutable Commit
      --json
          Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>
          Read this tracked component path from a published Project Snapshot
      --component <COMPONENT>
          Name of the component containing the definition
      --trusted-docker
          
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Maximum logical source bytes for all tracked service inputs (default: 512 MiB)
      --resource-budget <RESOURCE_BUDGET>
          Approve aggregate CPU_MILLIS:MEMORY_MIB for all services
      --project
          
  -h, --help
          Print help
```


## `ravel dev down`

```text
Stop services and preserve the last combined logs

Usage: ravel dev down [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev status`

```text
Usage: ravel dev status [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev logs`

```text
Usage: ravel dev logs [OPTIONS] <NAME> [SERVICE]

Arguments:
  <NAME>     
  [SERVICE]  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev port`

```text
Usage: ravel dev port [OPTIONS] <NAME> <SERVICE> <TARGET>

Arguments:
  <NAME>     
  <SERVICE>  
  <TARGET>   

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev restart`

```text
Usage: ravel dev restart [OPTIONS] <NAME> <SERVICE>

Arguments:
  <NAME>     
  <SERVICE>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel dev shell`

```text
Open a shell inside a named service, optionally with an explicit argv

Usage: ravel dev shell [OPTIONS] <NAME> <SERVICE> [-- <ARGV>...]

Arguments:
  <NAME>     
  <SERVICE>  
  [ARGV]...  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

