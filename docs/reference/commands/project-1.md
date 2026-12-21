# `ravel project`, part 1

[All `project` reference sections](project.md)

## `ravel project delivery`

```text
Trace an independent Commit through publication, Runs and recorded rollouts

Usage: ravel project delivery [OPTIONS] --commit <COMMIT> <COMPONENT>

Arguments:
  <COMPONENT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --commit <COMMIT>
          Exact independent native Commit to find
      --json
          Emit versioned JSON instead of human-readable output
      --ref <REFERENCES>
          Published Snapshot ref to report, repeat for more than one [default: main]
      --anchor <ANCHOR>
          Published Snapshot that identifies the component. Defaults to the first ref
      --carries
          Also classify exact patch copies, reverts and ambiguous evidence
      --retained
          Also scan inactive rollout generations
      --pending-before <PENDING_BEFORE>
          Continue pending Change Sets before this cursor
      --rollout-after <ROLLOUT_AFTER>
          Continue rollouts after this cursor
      --scan <SCAN>
          Maximum records to inspect in each pending or rollout page [default: 128]
      --limit <LIMIT>
          Maximum results in each evidence category, up to 256 [default: 20]
  -h, --help
          Print help
```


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
  create            Create a named workspace view pinned to one published Snapshot
  open              Make a named workspace view the active one
  status            Show a workspace view's pins and each bound component's local changes
  compare           Compare the published Snapshots pinned by two workspace names
  list              List local Project workspace views in case-insensitive name order
  repin             Move a workspace view to another published Snapshot under an exact guard
  close             Close a workspace view; no component files or Snapshots change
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
Create a named workspace view pinned to one published Snapshot

Usage: ravel project workspace create [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --from <FROM>  Published Snapshot ref or ID to pin [default: main]
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project workspace open`

```text
Make a named workspace view the active one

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
Show a workspace view's pins and each bound component's local changes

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
      --at <AT>
          Directory from which to resolve repository and project context
      --layout-only
          Report the exact configuration and pin changes without reading component storage
      --json
          Emit versioned JSON instead of human-readable output
      --patch
          Include changed lines in the mounted file comparison
      --name-only
          Report exact changed mounted paths without reading file bodies
      --path <PATHS>
          Restrict names-only output to this literal mounted path or prefix
      --paths-from <PATHS_FROM>
          Read literal mounted path prefixes, one UTF-8 path per line
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Bound path manifest input bytes (default: 1 MiB)
  -h, --help
          Print help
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
Move a workspace view to another published Snapshot under an exact guard

Usage: ravel project workspace repin [OPTIONS] --expect <EXPECT> --from <FROM> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  Refuse unless the view still pins this exact Snapshot
      --from <FROM>      Published Snapshot ref or ID to pin instead
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project workspace close`

```text
Close a workspace view; no component files or Snapshots change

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
      --at <AT>
          Directory from which to resolve repository and project context
      --ref <REFERENCE>
          [default: main]
      --json
          Emit versioned JSON instead of human-readable output
      --plan
          Explain prospective pins and competing changes without preparing an intent
      --paths
          List mounted paths changed in each inspected checkout relative to its exact base
      --expect <EXPECT>
          Exact current Snapshot at the target Project ref
      --reconcile-from <RECONCILE_FROM>
          Carry independent committed edits from this exact older workspace base
      --merge-components
          Prepare a native merge for competing selected components; require an older base
      --author-name <AUTHOR_NAME>
          Component merge author; defaults to RAVEL_AUTHOR_NAME
      --author-email <AUTHOR_EMAIL>
          Component merge author email; defaults to RAVEL_AUTHOR_EMAIL
      --component <COMPONENTS>
          Carry only these exact writable component names or UUIDs; others keep their published pins
      --include-dependencies
          Also carry selected components' explicitly declared dependencies
  -h, --help
          Print help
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
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --component <COMPONENTS>
          
      --json
          Emit versioned JSON instead of human-readable output
      --include-dependencies
          
      --paths-from <PATHS_FROM>
          Read exact mounted paths, one UTF-8 path per line
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Bound path manifest input bytes (default: 1 MiB)
      --select <PATHS>
          An exact Project mount or path beneath it. Can be repeated
  -h, --help
          Print help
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
  show                Show one Change Set's frozen selections, base Snapshot and phase
  list                List recent Change Sets and their phases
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
  prepare             Record an exact Change Set proposal without publishing it
  publish             Publish the exact proposal under the destination ref's validation policy
  abort               Abort the draft Change Set or an eligible unpublished proposal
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
Show one Change Set's frozen selections, base Snapshot and phase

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
List recent Change Sets and their phases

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
      --trusted-host           Run tasks directly on this host. An explicit trust decision, not a sandbox
      --docker                 Run each task in a Docker container instead of on the host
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
      --trusted-host           Run tasks directly on this host. An explicit trust decision, not a sandbox
      --docker                 Run each task in a Docker container instead of on the host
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
      --requests <REQUESTS>          Stop serving after this many requests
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

