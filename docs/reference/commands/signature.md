# `ravel signature`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Sign or verify exact local repository and Project identities

Usage: ravel signature [OPTIONS] <COMMAND>

Commands:
  keygen                Create a fresh owner-only seed and independently shareable public key
  public                Export the public key from an existing private seed
  sign-commit           
  verify-commit         
  sign-tag              Sign the exact tag name and its verified native target
  verify-tag            Verify a detached signature for the exact tag, not another alias
  sign-snapshot         
  sign-output           
  verify-output         
  pack-output           Package a signed Run output with all verified artifact bytes
  check-output-capsule  Verify a signed output capsule offline, optionally restoring its exact files
  sign-deployment       Sign an exact retained deployment generation and its verified producer
  verify-deployment     Verify exact historical deployment provenance, not current health
  sign-release          Sign the exact Project release plan, not a deployment or submission
  verify-release        Reconstruct and verify a detached signature for the exact Project release plan
  verify-snapshot       
  help                  Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel signature keygen`

```text
Create a fresh owner-only seed and independently shareable public key

Usage: ravel signature keygen [OPTIONS] --private <PRIVATE> --public <PUBLIC>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --private <PRIVATE>  
      --json               Emit versioned JSON instead of human-readable output
      --public <PUBLIC>    
  -h, --help               Print help
```


## `ravel signature public`

```text
Export the public key from an existing private seed

Usage: ravel signature public [OPTIONS] --private <PRIVATE> --into <INTO>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --private <PRIVATE>  
      --into <INTO>        
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel signature sign-commit`

```text
Usage: ravel signature sign-commit [OPTIONS] --private <PRIVATE> --into <INTO> [REVISION]

Arguments:
  [REVISION]  [default: @]

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --private <PRIVATE>  
      --into <INTO>        
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel signature verify-commit`

```text
Usage: ravel signature verify-commit [OPTIONS] --signature <SIGNATURE> <REVISION>

Arguments:
  <REVISION>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --public <PUBLIC>        Trust this exact public key for this verification
      --json                   Emit versioned JSON instead of human-readable output
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```


## `ravel signature sign-tag`

```text
Sign the exact tag name and its verified native target

Usage: ravel signature sign-tag [OPTIONS] --private <PRIVATE> --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --private <PRIVATE>  
      --into <INTO>        
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel signature verify-tag`

```text
Verify a detached signature for the exact tag, not another alias

Usage: ravel signature verify-tag [OPTIONS] --signature <SIGNATURE> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --public <PUBLIC>        Trust this exact public key for this verification
      --json                   Emit versioned JSON instead of human-readable output
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```


## `ravel signature sign-snapshot`

```text
Usage: ravel signature sign-snapshot [OPTIONS] --private <PRIVATE> --into <INTO> <SNAPSHOT>

Arguments:
  <SNAPSHOT>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --private <PRIVATE>  
      --into <INTO>        
      --json               Emit versioned JSON instead of human-readable output
  -h, --help               Print help
```


## `ravel signature sign-output`

```text
Usage: ravel signature sign-output [OPTIONS] --run <RUN> --task <TASK> --private <PRIVATE> --into <INTO>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --run <RUN>          
      --json               Emit versioned JSON instead of human-readable output
      --task <TASK>        
      --project            
      --private <PRIVATE>  
      --into <INTO>        
  -h, --help               Print help
```


## `ravel signature verify-output`

```text
Usage: ravel signature verify-output [OPTIONS] --run <RUN> --task <TASK> --signature <SIGNATURE>

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --run <RUN>              
      --json                   Emit versioned JSON instead of human-readable output
      --task <TASK>            
      --project                
      --public <PUBLIC>        Trust this exact public key for this verification
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```


## `ravel signature pack-output`

```text
Package a signed Run output with all verified artifact bytes

Usage: ravel signature pack-output [OPTIONS] --run <RUN> --task <TASK> --private <PRIVATE> --into <INTO>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --run <RUN>          
      --json               Emit versioned JSON instead of human-readable output
      --task <TASK>        
      --project            
      --cache-action       Also certify the exact fresh isolated host action for portable reuse
      --private <PRIVATE>  
      --into <INTO>        
  -h, --help               Print help
```


## `ravel signature check-output-capsule`

```text
Verify a signed output capsule offline, optionally restoring its exact files

Usage: ravel signature check-output-capsule [OPTIONS] --scope <SCOPE> --run <RUN> --task <TASK> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --scope <SCOPE>    
      --json             Emit versioned JSON instead of human-readable output
      --run <RUN>        
      --task <TASK>      
      --public <PUBLIC>  Trust this exact public key for this verification
      --trust <TRUST>    Apply a local key, scope and statement-type allowlist
      --into <INTO>      Restore verified files to this new directory. An existing path is never replaced
  -h, --help             Print help
```


## `ravel signature sign-deployment`

```text
Sign an exact retained deployment generation and its verified producer

Usage: ravel signature sign-deployment [OPTIONS] --generation <GENERATION> --private <PRIVATE> --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --generation <GENERATION>  
      --json                     Emit versioned JSON instead of human-readable output
      --project                  
      --backend                  Select a standalone Docker-backed service instead of a static or coherent rollout
      --private <PRIVATE>        
      --into <INTO>              
  -h, --help                     Print help
```


## `ravel signature verify-deployment`

```text
Verify exact historical deployment provenance, not current health

Usage: ravel signature verify-deployment [OPTIONS] --generation <GENERATION> --signature <SIGNATURE> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --generation <GENERATION>  
      --json                     Emit versioned JSON instead of human-readable output
      --project                  
      --backend                  Select a standalone Docker-backed service instead of a static or coherent rollout
      --public <PUBLIC>          Trust this exact public key for this verification
      --trust <TRUST>            Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>    
  -h, --help                     Print help
```


## `ravel signature sign-release`

```text
Sign the exact Project release plan, not a deployment or submission

Usage: ravel signature sign-release [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> --private <PRIVATE> --into <INTO> <SPEC>

Arguments:
  <SPEC>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>  
      --json                 Emit versioned JSON instead of human-readable output
      --run <RUN>            
      --private <PRIVATE>    
      --into <INTO>          
  -h, --help                 Print help
```


## `ravel signature verify-release`

```text
Reconstruct and verify a detached signature for the exact Project release plan

Usage: ravel signature verify-release [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> --signature <SIGNATURE> <SPEC>

Arguments:
  <SPEC>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>    
      --json                   Emit versioned JSON instead of human-readable output
      --run <RUN>              
      --public <PUBLIC>        Trust this exact public key for this verification
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```


## `ravel signature verify-snapshot`

```text
Usage: ravel signature verify-snapshot [OPTIONS] --signature <SIGNATURE> <SNAPSHOT>

Arguments:
  <SNAPSHOT>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --public <PUBLIC>        Trust this exact public key for this verification
      --json                   Emit versioned JSON instead of human-readable output
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```

