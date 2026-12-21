# `ravel backend`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Publish and supervise a verified local artifact-backed service

Usage: ravel backend [OPTIONS] <COMMAND>

Commands:
  validate  
  init      
  promote   
  rollback  
  retry     Retry exactly the currently desired failed generation
  stop      
  status    
  serve     
  help      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel backend validate`

```text
Usage: ravel backend validate [OPTIONS] <DEFINITION>

Arguments:
  <DEFINITION>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel backend init`

```text
Usage: ravel backend init [OPTIONS] --port <PORT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --port <PORT>  
      --project      
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel backend promote`

```text
Usage: ravel backend promote [OPTIONS] --run <RUN> --task <TASK> <NAME> <DEFINITION>

Arguments:
  <NAME>        
  <DEFINITION>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --project          
      --run <RUN>        
      --json             Emit versioned JSON instead of human-readable output
      --task <TASK>      
      --expect <EXPECT>  
  -h, --help             Print help
```


## `ravel backend rollback`

```text
Usage: ravel backend rollback [OPTIONS] --to <TO> --expect <EXPECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --project          
      --to <TO>          
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel backend retry`

```text
Retry exactly the currently desired failed generation

Usage: ravel backend retry [OPTIONS] --expect <EXPECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --project          
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel backend stop`

```text
Usage: ravel backend stop [OPTIONS] --expect <EXPECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --project          
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel backend status`

```text
Usage: ravel backend status [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel backend serve`

```text
Usage: ravel backend serve [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --project              
      --trusted-docker       
      --json                 Emit versioned JSON instead of human-readable output
      --requests <REQUESTS>  Stop serving after this many requests
  -h, --help                 Print help
```

