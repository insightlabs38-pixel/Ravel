# `ravel pack`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Build, inspect and reorganize verified Blob pack representations

Usage: ravel pack [OPTIONS] <COMMAND>

Commands:
  create            Pack exact Blob IDs from one native repository, leaving all loose objects intact
  from-revision     Pack distinct Blobs from one exact commit and its native ancestry
  attach            Add a complete verified Blob pack to the native read catalog. Keep all loose objects
  staging           Inspect unpublished pack attachment files; never touches registered packs
  repack            Recombine the active routes of attached packs; keep every prior physical copy
  verify            Verify the index and every payload; optionally reconstruct a damaged footer in memory
  hydrate           Restore exact Blobs to the repository pool; no refs or repository metadata are changed
  recover-revision  Recover only missing Blobs from an exact native revision and its ancestors
  extract           Extract and verify one exact Blob into a new file without changing the pack
  help              Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pack create`

```text
Pack exact Blob IDs from one native repository, leaving all loose objects intact

Usage: ravel pack create [OPTIONS] --into <INTO> <BLOBS>...

Arguments:
  <BLOBS>...  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --compact      Use optional compressed interchange for cold storage; default remains raw v1
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel pack from-revision`

```text
Pack distinct Blobs from one exact commit and its native ancestry

Usage: ravel pack from-revision [OPTIONS] --into <INTO> [SOURCE]

Arguments:
  [SOURCE]  [default: @]

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --compact      Use optional compressed interchange for cold storage; default remains raw v1
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel pack attach`

```text
Add a complete verified Blob pack to the native read catalog. Keep all loose objects

Usage: ravel pack attach [OPTIONS] <PACK>

Arguments:
  <PACK>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pack staging`

```text
Inspect unpublished pack attachment files; never touches registered packs

Usage: ravel pack staging [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --cleanup  Remove only closed, recognized files while holding the private staging lease
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pack repack`

```text
Recombine the active routes of attached packs; keep every prior physical copy

Usage: ravel pack repack [OPTIONS] --from <SOURCES>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <SOURCES>
          
      --compact
          
      --json
          Emit versioned JSON instead of human-readable output
      --dry-run
          Verify the sources and preview the replacement size without writing
      --expect-plan <EXPECT_PLAN>
          Match the exact plan ID returned by a previous dry-run
      --source-budget <SOURCE_BUDGET>
          Maximum physical bytes to scan across source packs. Defaults to 512 MiB
      --payload-budget <PAYLOAD_BUDGET>
          Maximum decoded bytes in the replacement pack. Defaults to 128 MiB
  -h, --help
          Print help
```


## `ravel pack verify`

```text
Verify the index and every payload; optionally reconstruct a damaged footer in memory

Usage: ravel pack verify [OPTIONS] <PACK>

Arguments:
  <PACK>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --recover-index  
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel pack hydrate`

```text
Restore exact Blobs to the repository pool; no refs or repository metadata are changed

Usage: ravel pack hydrate [OPTIONS] <PACK>

Arguments:
  <PACK>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --recover-index  
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel pack recover-revision`

```text
Recover only missing Blobs from an exact native revision and its ancestors

Usage: ravel pack recover-revision [OPTIONS] --from-pack <PACKS> [SOURCE]

Arguments:
  [SOURCE]  [default: @]

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --from-pack <PACKS>  
      --json               Emit versioned JSON instead of human-readable output
      --recover-index      
      --dry-run            
  -h, --help               Print help
```


## `ravel pack extract`

```text
Extract and verify one exact Blob into a new file without changing the pack

Usage: ravel pack extract [OPTIONS] --into <INTO> <PACK> <BLOB>

Arguments:
  <PACK>  
  <BLOB>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --into <INTO>    
      --json           Emit versioned JSON instead of human-readable output
      --recover-index  
  -h, --help           Print help
```

