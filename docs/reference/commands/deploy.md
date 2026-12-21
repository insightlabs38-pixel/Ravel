# `ravel deploy`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Publish and supervise loopback static deployment generations

Usage: ravel deploy [OPTIONS] <COMMAND>

Commands:
  init      Record a named loopback static deployment
  promote   Verify and select a successful task's artifact
  rollback  Select a prior verified generation and stop any active follow rule
  follow    Follow future successful executions of this exact pipeline/task
  unfollow  Stop automatic promotion without changing desired source
  refresh   Reconcile matching local successful Runs once
  status    Inspect desired and last observed healthy generations
  serve     Run the loopback supervisor in the foreground
  help      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel deploy init`

```text
Record a named loopback static deployment

Usage: ravel deploy init [OPTIONS] --port <PORT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --port <PORT>                  
      --project                      
      --json                         Emit versioned JSON instead of human-readable output
      --spool-budget <SPOOL_BUDGET>  Serve through verified temporary storage under this per-generation byte budget
  -h, --help                         Print help
```


## `ravel deploy promote`

```text
Verify and select a successful task's artifact

Usage: ravel deploy promote [OPTIONS] --run <RUN> --task <TASK> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --project          
      --run <RUN>        
      --json             Emit versioned JSON instead of human-readable output
      --task <TASK>      
      --expect <EXPECT>  
  -h, --help             Print help
```


## `ravel deploy rollback`

```text
Select a prior verified generation and stop any active follow rule

Usage: ravel deploy rollback [OPTIONS] --to <TO> --expect <EXPECT> <NAME>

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


## `ravel deploy follow`

```text
Follow future successful executions of this exact pipeline/task

Usage: ravel deploy follow [OPTIONS] --pipeline <PIPELINE> --task <TASK> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --pipeline <PIPELINE>  
      --project              
      --json                 Emit versioned JSON instead of human-readable output
      --task <TASK>          
      --expect <EXPECT>      Refuse to arm if a different generation is currently desired
  -h, --help                 Print help
```


## `ravel deploy unfollow`

```text
Stop automatic promotion without changing desired source

Usage: ravel deploy unfollow [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel deploy refresh`

```text
Reconcile matching local successful Runs once

Usage: ravel deploy refresh [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel deploy status`

```text
Inspect desired and last observed healthy generations

Usage: ravel deploy status [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel deploy serve`

```text
Run the loopback supervisor in the foreground

Usage: ravel deploy serve [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --project              
      --requests <REQUESTS>  Stop serving after this many requests
      --json                 Emit versioned JSON instead of human-readable output
  -h, --help                 Print help
```

