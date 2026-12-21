# `ravel pool`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Create or inspect a machine-local shared object pool

Usage: ravel pool [OPTIONS] <COMMAND>

Commands:
  init                      Create an independent shared pool with a durable enrollment ledger
  maintenance-check         Observe a guarded pool's exclusive availability without mutating it
  maintenance-plan          Deep guarded inventory of exact roots, loose objects, and pack routes; deletes nothing
  compact-loose             Preview or retire exact redundant loose Blobs from a guarded pool (Unix)
  quarantine-pack           Preview or quarantine one completely superseded guarded pack (Unix)
  release-quarantine        Preview or release a guarded quarantine only after proving all archived data survives (Unix)
  release-unseen-pack       Retire a guarded pack against an independent backup and optional survivor subset (Unix)
  quarantine-loose          Reversibly quarantine exact loose Blobs absent from every guarded root (Unix)
  restore-loose-quarantine  Restore the exact loose names from a guarded quarantine (Unix)
  export-loose-quarantine   Export a completed loose quarantine as a standalone verified compact Blob pack (Unix)
  release-loose-quarantine  Release local quarantine names only against a verified independent backup (Unix)
  status                    List repository enrollments without changing any objects or refs
  rebind                    Rebind the selected repository to its same relocated shared pool; never removes storage
  checkpoint                Build a separate recovery image containing the exact enrolled root closure
  verify-checkpoint         Deeply verify an independent retained pool checkpoint
  check-recovery            Check a pinned checkpoint against every current enrolled repository without moving data
  recover-checkpoint        Recover an offline pool checkpoint into a fresh alternative directory
  loose-staging             Observe unpublished large Blob stages in the active repository's pool
  audit                     Inspect physical storage and observed roots, without reclaiming objects
  help                      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pool init`

```text
Create an independent shared pool with a durable enrollment ledger

Usage: ravel pool init [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --guarded  Use a new reader-format fence for cooperating maintenance checks
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pool maintenance-check`

```text
Observe a guarded pool's exclusive availability without mutating it

Usage: ravel pool maintenance-check [OPTIONS] --expect <EXPECT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel pool maintenance-plan`

```text
Deep guarded inventory of exact roots, loose objects, and pack routes; deletes nothing

Usage: ravel pool maintenance-plan [OPTIONS] --expect-pool <EXPECT_POOL> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          Require this frozen root-set receipt instead of just reporting the current one
      --json
          Emit versioned JSON instead of human-readable output
      --top-unseen <TOP_UNSEEN>
          Optional maximum number of loose unseen objects to describe [default: 0]
  -h, --help
          Print help
```


## `ravel pool compact-loose`

```text
Preview or retire exact redundant loose Blobs from a guarded pool (Unix)

Usage: ravel pool compact-loose [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --expect-pack <EXPECT_PACK> --blob <BLOB> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-pack <EXPECT_PACK>
          
      --blob <BLOB>
          
      --apply
          Remove only the duplicate loose names; the checked pack is retained
  -h, --help
          Print help
```


## `ravel pool quarantine-pack`

```text
Preview or quarantine one completely superseded guarded pack (Unix)

Usage: ravel pool quarantine-pack [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --pack <PACK> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --pack <PACK>
          
      --expect-plan <EXPECT_PLAN>
          Apply only this exact plan. The quarantined pack is never deleted
  -h, --help
          Print help
```


## `ravel pool release-quarantine`

```text
Preview or release a guarded quarantine only after proving all archived data survives (Unix)

Usage: ravel pool release-quarantine [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --pack <PACK> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --pack <PACK>
          
      --expect-plan <EXPECT_PLAN>
          Release only this exact archived copy; omit to preview
  -h, --help
          Print help
```


## `ravel pool release-unseen-pack`

```text
Retire a guarded pack against an independent backup and optional survivor subset (Unix)

Usage: ravel pool release-unseen-pack [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --pack <PACK> --backup <BACKUP> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --pack <PACK>
          
      --backup <BACKUP>
          
      --survivor-pack <SURVIVOR_PACK>
          Explicit backup-compatible subset that should stay in the live pool
      --expect-plan <EXPECT_PLAN>
          Authorize this exact release; omit to preview without changing storage
  -h, --help
          Print help
```


## `ravel pool quarantine-loose`

```text
Reversibly quarantine exact loose Blobs absent from every guarded root (Unix)

Usage: ravel pool quarantine-loose [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --blob <BLOB> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --blob <BLOB>
          
      --expect-plan <EXPECT_PLAN>
          Apply only this exact selection. Omit to preview
  -h, --help
          Print help
```


## `ravel pool restore-loose-quarantine`

```text
Restore the exact loose names from a guarded quarantine (Unix)

Usage: ravel pool restore-loose-quarantine [OPTIONS] --expect-pool <EXPECT_POOL> --plan <PLAN> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>  
      --json                       Emit versioned JSON instead of human-readable output
      --plan <PLAN>                
  -h, --help                       Print help
```


## `ravel pool export-loose-quarantine`

```text
Export a completed loose quarantine as a standalone verified compact Blob pack (Unix)

Usage: ravel pool export-loose-quarantine [OPTIONS] --expect-pool <EXPECT_POOL> --plan <PLAN> --into <INTO> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>  
      --json                       Emit versioned JSON instead of human-readable output
      --plan <PLAN>                
      --into <INTO>                
  -h, --help                       Print help
```


## `ravel pool release-loose-quarantine`

```text
Release local quarantine names only against a verified independent backup (Unix)

Usage: ravel pool release-loose-quarantine [OPTIONS] --expect-pool <EXPECT_POOL> --expect-root-set <EXPECT_ROOT_SET> --plan <PLAN> --backup <BACKUP> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          
      --expect-root-set <EXPECT_ROOT_SET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --plan <PLAN>
          
      --backup <BACKUP>
          
      --expect-backup <EXPECT_BACKUP>
          Require this exact exported pack to remove local names; omit to preview
  -h, --help
          Print help
```


## `ravel pool status`

```text
List repository enrollments without changing any objects or refs

Usage: ravel pool status [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pool rebind`

```text
Rebind the selected repository to its same relocated shared pool; never removes storage

Usage: ravel pool rebind [OPTIONS] --expect <EXPECT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel pool checkpoint`

```text
Build a separate recovery image containing the exact enrolled root closure

Usage: ravel pool checkpoint [OPTIONS] --into <INTO> --expect-root-set <EXPECT_ROOT_SET> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          Hold the named format-4 guarded source exclusively; supports wide enrollment
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-root-set <EXPECT_ROOT_SET>
          
      --packed
          Use immutable packs in the inert checkpoint
      --group-metadata
          Keep large metadata closure in disjoint immutable groups
      --byte-budget <BYTE_BUDGET>
          Override the 2 GiB decoded checkpoint budget
  -h, --help
          Print help
```


## `ravel pool verify-checkpoint`

```text
Deeply verify an independent retained pool checkpoint

Usage: ravel pool verify-checkpoint [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --byte-budget <BYTE_BUDGET>  Independently admit this many decoded bytes before opening the image
      --json                       Emit versioned JSON instead of human-readable output
  -h, --help                       Print help
```


## `ravel pool check-recovery`

```text
Check a pinned checkpoint against every current enrolled repository without moving data

Usage: ravel pool check-recovery [OPTIONS] --expect-checkpoint <EXPECT_CHECKPOINT> <SOURCE> <CHECKPOINT>

Arguments:
  <SOURCE>      
  <CHECKPOINT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-pool <EXPECT_POOL>
          Hold the named format-4 guarded source exclusively; supports wide enrollment
      --expect-checkpoint <EXPECT_CHECKPOINT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --byte-budget <BYTE_BUDGET>
          Independently admit this many decoded bytes before opening the image
  -h, --help
          Print help
```


## `ravel pool recover-checkpoint`

```text
Recover an offline pool checkpoint into a fresh alternative directory

Usage: ravel pool recover-checkpoint [OPTIONS] --into <INTO> --expect-checkpoint <EXPECT_CHECKPOINT> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --expect-checkpoint <EXPECT_CHECKPOINT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --packed-live
          Install a writable compact pool with a newer-format reader boundary
      --guarded-live
          Install the opt-in guarded reader format, preserving exact content
      --pack-blobs
          Keep guarded Blob bodies in checked packs instead of rebuilding loose copies
      --group-metadata
          Use grouped metadata for compact or guarded packed recovery when worthwhile
      --reuse-image-blob-pack
          Copy a checked identical compact Blob pack instead of re-encoding it
      --byte-budget <BYTE_BUDGET>
          Independently admit this many decoded bytes before opening the image
  -h, --help
          Print help
```


## `ravel pool loose-staging`

```text
Observe unpublished large Blob stages in the active repository's pool

Usage: ravel pool loose-staging [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --cleanup  Remove only managed unpublished stages while excluding all current writers
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pool audit`

```text
Inspect physical storage and observed roots, without reclaiming objects

Usage: ravel pool audit [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --deep
          
      --freeze-roots
          Capture registered repository roots while reserving their metadata writers
      --json
          Emit versioned JSON instead of human-readable output
      --expect-root-set <EXPECT_ROOT_SET>
          Refuse if the newly captured registered root set differs from this receipt
      --top-unseen <TOP_UNSEEN>
          List at most N loose files unseen from the captured roots; never remove them
  -h, --help
          Print help
```

