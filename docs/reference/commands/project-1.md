# `ravel project`, part 1

[All `project` reference sections](project.md)

## `ravel project init`

```text
Initialize a Project without converting any repository

Usage: ravel project init [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project show`

```text
Show identity, manifest version, and component bindings

Usage: ravel project show [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project status`

```text
Diagnose missing and mismatched local component bindings

Usage: ravel project status [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project manifest`

```text
Emit the portable Project manifest

Usage: ravel project manifest [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project git-handoff`

```text
Publish one exact packed Git repository per selected Project component

Usage: ravel project git-handoff [OPTIONS] --into <INTO> <SNAPSHOT>

Arguments:
  <SNAPSHOT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --expect <EXPECT>
          Refuse if the selected ref has moved from this exact Snapshot
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENTS>
          Select a component by its exact name (repeatable); default all
      --algorithm <ALGORITHM>
          Default bare Git object format (sha1 or sha256) [default: sha1]
      --component-format <ALGORITHMS>
          Override the object format of a selected component (NAME=sha1 or NAME=sha256)
      --object-budget <OBJECT_BUDGET>
          Typed object/graph budget per component; default one million
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Explicit oversized-Blob streaming budget per component
  -h, --help
          Print help
```


## `ravel project git-adopt`

```text
Adopt receipt-pinned Git repositories as an independent native Project

Usage: ravel project git-adopt [OPTIONS] --expect-receipt <EXPECT_RECEIPT> --into <INTO> --name <NAME> <HANDOFF>

Arguments:
  <HANDOFF>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-receipt <EXPECT_RECEIPT>
          Exact receipt ID printed by the trusted Git handoff exporter
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --name <NAME>
          
      --object-budget <OBJECT_BUDGET>
          Explicit typed graph admission for import and verification
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Explicit oversized-Blob streaming budget per component
  -h, --help
          Print help
```


## `ravel project apply`

```text
Apply an explicitly edited strict TOML manifest at an expected version

Usage: ravel project apply [OPTIONS] --expect <EXPECT> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project workspace`

```text
Select independently managed component working copies

Usage: ravel project workspace [OPTIONS] <COMMAND>

Commands:
  create            
  open              
  status            
  compare           Compare the published Snapshots pinned by two workspace names
  list              List local Project workspace views in case-insensitive name order
  repin             
  close             
  provision         Provision independent writable component checkouts of one published Snapshot
  resume-provision  Resume a writable checkout provisioning claim without touching source checkouts
  move              Move a registered independent checkout root without altering its files
  cancel-move       Release a pending move only if the exact original root still exists
  propose           Prepare a Snapshot from exact committed independent checkout heads
  materialize-lfs   Project selected Git LFS payloads from one pinned view and approved offline store
  materialize       Write exact pinned component trees into a fresh directory
  help              Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace create`

```text
Usage: ravel project workspace create [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --from <FROM>  [default: main]
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project workspace open`

```text
Usage: ravel project workspace open [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace status`

```text
Usage: ravel project workspace status [OPTIONS] [NAME]

Arguments:
  [NAME]  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace compare`

```text
Compare the published Snapshots pinned by two workspace names

Usage: ravel project workspace compare [OPTIONS] <FROM> <TO>

Arguments:
  <FROM>  
  <TO>    

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --layout-only  Report the exact configuration and pin changes without reading component storage
      --json         Emit versioned JSON instead of human-readable output
      --patch        Include changed lines in the mounted file comparison
  -h, --help         Print help
```


## `ravel project workspace list`

```text
List local Project workspace views in case-insensitive name order

Usage: ravel project workspace list [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  Return one page of 1–1000 views
      --after <AFTER>  Start strictly after this name, even if it has been closed
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project workspace repin`

```text
Usage: ravel project workspace repin [OPTIONS] --expect <EXPECT> --from <FROM> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --from <FROM>      
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project workspace close`

```text
Usage: ravel project workspace close [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace provision`

```text
Provision independent writable component checkouts of one published Snapshot

Usage: ravel project workspace provision [OPTIONS] --from <FROM> --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                 Directory from which to resolve repository and project context
      --from <FROM>             
      --into <INTO>             
      --json                    Emit versioned JSON instead of human-readable output
      --component <COMPONENTS>  Provision only these exact component names or UUIDs; omit to provision all
      --include-dependencies    
  -h, --help                    Print help
```


## `ravel project workspace resume-provision`

```text
Resume a writable checkout provisioning claim without touching source checkouts

Usage: ravel project workspace resume-provision [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace move`

```text
Move a registered independent checkout root without altering its files

Usage: ravel project workspace move [OPTIONS] --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project workspace cancel-move`

```text
Release a pending move only if the exact original root still exists

Usage: ravel project workspace cancel-move [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project workspace propose`

```text
Prepare a Snapshot from exact committed independent checkout heads

Usage: ravel project workspace propose [OPTIONS] --expect <EXPECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --ref <REFERENCE>  [default: main]
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project workspace materialize-lfs`

```text
Project selected Git LFS payloads from one pinned view and approved offline store

Usage: ravel project workspace materialize-lfs [OPTIONS] --into <INTO> --store <STORE> --byte-budget <BYTE_BUDGET> --select <PATHS> [NAME]

Arguments:
  [NAME]  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --into <INTO>                
      --json                       Emit versioned JSON instead of human-readable output
      --store <STORE>              
      --byte-budget <BYTE_BUDGET>  
      --select <PATHS>             Select a complete path under a component mount (repeatable)
  -h, --help                       Print help
```


## `ravel project workspace materialize`

```text
Write exact pinned component trees into a fresh directory

Usage: ravel project workspace materialize [OPTIONS] --into <INTO> [NAME]

Arguments:
  [NAME]  

Options:
      --at <AT>                 Directory from which to resolve repository and project context
      --into <INTO>             
      --component <COMPONENTS>  
      --json                    Emit versioned JSON instead of human-readable output
      --include-dependencies    
      --select <PATHS>          An exact Project mount or path beneath it. Can be repeated
  -h, --help                    Print help
```


## `ravel project smartlog`

```text
Show selected component pins, Snapshot history and coordinated Change Sets

Usage: ravel project smartlog [OPTIONS] [SOURCE]

Arguments:
  [SOURCE]  [default: main]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project change-set`

```text
Coordinate immutable Change revisions across components

Usage: ravel project change-set [OPTIONS] <COMMAND>

Commands:
  create              Freeze exact Change revisions at a published Project Snapshot
  show                
  list                
  queue-plan          Inspect exact ordered Change Set prefixes and cross-component dependencies
  queue-test          Execute one exact queue prefix in an independent, non-authoritative ledger
  queue-triage        Find observed failing and passing Change Set groups without publishing or assuming monotonicity
  queue-preview       Serve a verified, previously tested prefix without rerunning its tasks
  queue-prepare       Prepare one reviewed queue prefix for ordinary fresh protected CI
  queue-status        Read the fixed ordered selections retained with a prepared queue intent
  evidence            Trace the exact Change Set candidate into recorded Runs and releases
  exposure            Find pending Change Sets whose exact candidate would contain the named Commit
  overlap             Find copies already landed and exact duplicate pending changes
  validate            Validate structure, source pins and object closure; does not run CI
  diff                Review the frozen file changes at their exact published Project mounts
  export-review       Export exact selected draft history for independent offline review
  read-review         Verify and review a portable draft without opening a user's Project
  materialize-review  Materialize exact proposed files from a verified review, without publishing
  review-delta        Reuse byte-identical sections of an exact prior offline review
  expand-review       Reconstruct a complete offline review from its exact base and delta
  impact              Explain task impact from the frozen Change Set without preparing it or running CI
  restack-plan        Review detached restack conflicts across all selected components
  prepare-restack     Prepare, but do not publish, an exact coordinated restack proposal
  restack-status      Read the persisted source and decisions of a restacked Snapshot intent
  prepare             
  publish             
  abort               
  help                Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project change-set create`

```text
Freeze exact Change revisions at a published Project Snapshot

Usage: ravel project change-set create [OPTIONS] --description <DESCRIPTION> --select <SELECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                    Directory from which to resolve repository and project context
      --description <DESCRIPTION>  
      --base <BASE>                [default: main]
      --json                       Emit versioned JSON instead of human-readable output
      --select <SELECT>            COMPONENT=CHANGE or COMPONENT=CHANGE@FULL_REVISION
  -h, --help                       Print help
```


## `ravel project change-set show`

```text
Usage: ravel project change-set show [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project change-set list`

```text
Usage: ravel project change-set list [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project change-set queue-plan`

```text
Inspect exact ordered Change Set prefixes and cross-component dependencies

Usage: ravel project change-set queue-plan [OPTIONS] --set <SETS>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --base <BASE>        [default: main]
      --json               Emit versioned JSON instead of human-readable output
      --set <SETS>         Change Set names in the intended order; repeat for every item
      --into <INTO>        Rehearse one compatible prefix in a fresh plain directory
      --through <THROUGH>  
      --expect <EXPECT>    
  -h, --help               Print help
```


## `ravel project change-set queue-test`

```text
Execute one exact queue prefix in an independent, non-authoritative ledger

Usage: ravel project change-set queue-test [OPTIONS] --set <SETS> --through <THROUGH> --expect <EXPECT> --pipeline <PIPELINE> --component <COMPONENT> --evidence <EVIDENCE>

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --base <BASE>            [default: main]
      --json                   Emit versioned JSON instead of human-readable output
      --set <SETS>             
      --through <THROUGH>      
      --expect <EXPECT>        
      --pipeline <PIPELINE>    
      --component <COMPONENT>  
      --trusted-host           
      --docker                 
      --evidence <EVIDENCE>    
  -h, --help                   Print help
```


## `ravel project change-set queue-triage`

```text
Find observed failing and passing Change Set groups without publishing or assuming monotonicity

Usage: ravel project change-set queue-triage [OPTIONS] --set <SETS> --expect <EXPECT> --pipeline <PIPELINE> --component <COMPONENT> --task <TASK> --evidence <EVIDENCE>

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --base <BASE>            [default: main]
      --json                   Emit versioned JSON instead of human-readable output
      --set <SETS>             
      --expect <EXPECT>        
      --pipeline <PIPELINE>    
      --component <COMPONENT>  
      --task <TASK>            
      --trusted-host           
      --docker                 
      --verdict <VERDICT>      [default: run]
      --budget <BUDGET>        Maximum candidates, including the baseline and structural conflicts [default: 32]
      --evidence <EVIDENCE>    
  -h, --help                   Print help
```


## `ravel project change-set queue-preview`

```text
Serve a verified, previously tested prefix without rerunning its tasks

Usage: ravel project change-set queue-preview [OPTIONS] --set <SETS> --through <THROUGH> --expect <EXPECT> --evidence <EVIDENCE> --run <RUN> --task <TASK>

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --base <BASE>                  [default: main]
      --json                         Emit versioned JSON instead of human-readable output
      --set <SETS>                   
      --through <THROUGH>            
      --expect <EXPECT>              
      --evidence <EVIDENCE>          
      --run <RUN>                    
      --task <TASK>                  
      --spool-budget <SPOOL_BUDGET>  [default: 33554432]
      --port <PORT>                  [default: 0]
      --requests <REQUESTS>          
      --serve-for <SERVE_FOR>        Stop admitting requests this many seconds after the preview is ready
  -h, --help                         Print help
```


## `ravel project change-set queue-prepare`

```text
Prepare one reviewed queue prefix for ordinary fresh protected CI

Usage: ravel project change-set queue-prepare [OPTIONS] --set <SETS> --through <THROUGH> --expect <EXPECT>

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --base <BASE>        [default: main]
      --json               Emit versioned JSON instead of human-readable output
      --set <SETS>         
      --through <THROUGH>  
      --expect <EXPECT>    
      --ref <REFERENCE>    [default: main]
  -h, --help               Print help
```


## `ravel project change-set queue-status`

```text
Read the fixed ordered selections retained with a prepared queue intent

Usage: ravel project change-set queue-status [OPTIONS] <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project change-set evidence`

```text
Trace the exact Change Set candidate into recorded Runs and releases

Usage: ravel project change-set evidence [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
      --retained       Include retained generations, not just desired or recorded-serving ones
  -h, --help           Print help
```


## `ravel project change-set exposure`

```text
Find pending Change Sets whose exact candidate would contain the named Commit

Usage: ravel project change-set exposure [OPTIONS] --contains <CONTAINS> <REPOSITORY>

Arguments:
  <REPOSITORY>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --contains <CONTAINS>  
      --fix <FIX>            Also report ancestry of this named fix, without inferring behavior
      --json                 Emit versioned JSON instead of human-readable output
      --before <BEFORE>      
      --scan <SCAN>          [default: 128]
      --limit <LIMIT>        [default: 20]
      --equivalent           Include exact copied and reverted fragments, not just ancestry
  -h, --help                 Print help
```


## `ravel project change-set overlap`

```text
Find copies already landed and exact duplicate pending changes

Usage: ravel project change-set overlap [OPTIONS]

Options:
      --against <AGAINST>  [default: main]
      --at <AT>            Directory from which to resolve repository and project context
      --json               Emit versioned JSON instead of human-readable output
      --scan <SCAN>        [default: 64]
      --budget <BUDGET>    [default: 50000]
  -h, --help               Print help
```


## `ravel project change-set validate`

```text
Validate structure, source pins and object closure; does not run CI

Usage: ravel project change-set validate [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project change-set diff`

```text
Review the frozen file changes at their exact published Project mounts

Usage: ravel project change-set diff [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --patch    Include bounded per-line edits in the review
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project change-set export-review`

```text
Export exact selected draft history for independent offline review

Usage: ravel project change-set export-review [OPTIONS] --into <INTO> <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project change-set read-review`

```text
Verify and review a portable draft without opening a user's Project

Usage: ravel project change-set read-review [OPTIONS] <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --scratch <SCRATCH>  
      --json               Emit versioned JSON instead of human-readable output
      --patch              
  -h, --help               Print help
```


## `ravel project change-set materialize-review`

```text
Materialize exact proposed files from a verified review, without publishing

Usage: ravel project change-set materialize-review [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>            Directory from which to resolve repository and project context
      --into <INTO>        
      --json               Emit versioned JSON instead of human-readable output
      --scratch <SCRATCH>  
  -h, --help               Print help
```


## `ravel project change-set review-delta`

```text
Reuse byte-identical sections of an exact prior offline review

Usage: ravel project change-set review-delta [OPTIONS] --into <INTO> <BASE> <TARGET>

Arguments:
  <BASE>    
  <TARGET>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project change-set expand-review`

```text
Reconstruct a complete offline review from its exact base and delta

Usage: ravel project change-set expand-review [OPTIONS] --into <INTO> <BASE> <DELTA>

Arguments:
  <BASE>   
  <DELTA>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --into <INTO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project change-set impact`

```text
Explain task impact from the frozen Change Set without preparing it or running CI

Usage: ravel project change-set impact [OPTIONS] --component <COMPONENT> <CHANGE_SET> <PIPELINE>

Arguments:
  <CHANGE_SET>  
  <PIPELINE>    

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --component <COMPONENT>  
      --json                   Emit versioned JSON instead of human-readable output
  -h, --help                   Print help
```


## `ravel project change-set restack-plan`

```text
Review detached restack conflicts across all selected components

Usage: ravel project change-set restack-plan [OPTIONS] --onto <ONTO> <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --onto <ONTO>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project change-set prepare-restack`

```text
Prepare, but do not publish, an exact coordinated restack proposal

Usage: ravel project change-set prepare-restack [OPTIONS] --expect <EXPECT> <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --ref <REFERENCE>
          [default: main]
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --committer-name <COMMITTER_NAME>
          
      --committer-email <COMMITTER_EMAIL>
          
      --resolve <RESOLVE>
          Resolve an exact conflict as COMPONENT:PATH=ours|theirs|base
  -h, --help
          Print help
```


## `ravel project change-set restack-status`

```text
Read the persisted source and decisions of a restacked Snapshot intent

Usage: ravel project change-set restack-status [OPTIONS] <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

