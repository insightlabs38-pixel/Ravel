# `ravel project`, part 2

[All `project` reference sections](project.md)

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


## `ravel project change-set prepare`

```text
Record an exact Change Set proposal without publishing it

Usage: ravel project change-set prepare [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --ref <REFERENCE>  Project ref the proposal targets [default: main]
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project change-set publish`

```text
Publish the exact proposal under the destination ref's validation policy

Usage: ravel project change-set publish [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --ref <REFERENCE>  Project ref to advance [default: main]
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project change-set abort`

```text
Abort the draft Change Set or an eligible unpublished proposal

Usage: ravel project change-set abort [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot`

```text
Prepare, publish, inspect, and compare exact Project Snapshots

Usage: ravel project snapshot [OPTIONS] <COMMAND>

Commands:
  create            Prepare and publish a Snapshot. Existing component pins stay frozen by default
  prepare           Record an immutable proposal without publishing a ref
  plan-tracking     Preview a three-way Project reconciliation without changing any refs
  prepare-tracking  Prepare non-conflicting incoming pins, preserving independent local changes
  prepare-revert    Restore an ancestor's exact selected pins without rewinding Project history
  pending           Inspect one or all pending proposals
  resume            Finish a proposal using its exact recorded component commits
  attest            Attach a successful exact-pipeline Run to a prepared Snapshot
  abort             Abort an unpublished proposal without deleting retention roots
  show              Show a Snapshot by published ref, tracking:NAME, or exact ID
  fork              Create a new ref pointing to an already published Snapshot
  tracking          List explicitly fetched upstream Snapshots without mixing in published refs
  refs              List the Project's published Snapshot refs
  list              List recently published Snapshots
  history           Query one published ancestry with optional exact component or path filters
  history-page      Page over exact first-parent ancestry without scanning the whole history
  evidence          Show recorded local Runs, outputs, and releases for an exact Snapshot
  query             Query exact published Snapshot sets across independent Project refs
  blame             Attribute lines at one composed path to exact first-parent Snapshots
  diff              Compare files across the exact composed trees of published Snapshots
  compare           Compare exact histories, pins and effective content identities
  help              Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot create`

```text
Prepare and publish a Snapshot. Existing component pins stay frozen by default

Usage: ravel project snapshot create [OPTIONS]

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --ref <REFERENCE>                [default: main]
      --expect <EXPECT>                Optionally assert the expected prior Snapshot
      --json                           Emit versioned JSON instead of human-readable output
      --pin <PIN>                      Explicit component revision, e.g. --pin library=branch:main
      --object-budget <OBJECT_BUDGET>  Maximum typed objects proved per component before publishing
  -h, --help                           Print help
```


## `ravel project snapshot prepare`

```text
Record an immutable proposal without publishing a ref

Usage: ravel project snapshot prepare [OPTIONS]

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --ref <REFERENCE>  [default: main]
      --expect <EXPECT>  Optionally assert the expected prior Snapshot
      --json             Emit versioned JSON instead of human-readable output
      --pin <PIN>        Explicit component revision, e.g. --pin library=branch:main
  -h, --help             Print help
```


## `ravel project snapshot plan-tracking`

```text
Preview a three-way Project reconciliation without changing any refs

Usage: ravel project snapshot plan-tracking [OPTIONS] --expect <EXPECT> --expect-incoming <EXPECT_INCOMING> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --ref <REFERENCE>
          [default: main]
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-incoming <EXPECT_INCOMING>
          
  -h, --help
          Print help
```


## `ravel project snapshot prepare-tracking`

```text
Prepare non-conflicting incoming pins, preserving independent local changes

Usage: ravel project snapshot prepare-tracking [OPTIONS] --expect <EXPECT> --expect-incoming <EXPECT_INCOMING> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --ref <REFERENCE>
          [default: main]
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-incoming <EXPECT_INCOMING>
          
  -h, --help
          Print help
```


## `ravel project snapshot prepare-revert`

```text
Restore an ancestor's exact selected pins without rewinding Project history

Usage: ravel project snapshot prepare-revert [OPTIONS] --expect <EXPECT> <TARGET>

Arguments:
  <TARGET>  

Options:
      --at <AT>                 Directory from which to resolve repository and project context
      --ref <REFERENCE>         [default: main]
      --expect <EXPECT>         
      --json                    Emit versioned JSON instead of human-readable output
      --component <COMPONENTS>  Revert only these components (name or UUID); keep other current pins
      --include-dependencies    Include dependencies of the selected components in the revert
  -h, --help                    Print help
```


## `ravel project snapshot pending`

```text
Inspect one or all pending proposals

Usage: ravel project snapshot pending [OPTIONS] [OPERATION]

Arguments:
  [OPERATION]  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot resume`

```text
Finish a proposal using its exact recorded component commits

Usage: ravel project snapshot resume [OPTIONS] <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --object-budget <OBJECT_BUDGET>  Maximum typed objects proved per component before publishing
      --json                           Emit versioned JSON instead of human-readable output
  -h, --help                           Print help
```


## `ravel project snapshot attest`

```text
Attach a successful exact-pipeline Run to a prepared Snapshot

Usage: ravel project snapshot attest [OPTIONS] --run <RUN> <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>    Directory from which to resolve repository and project context
      --run <RUN>  Successful Run of the Project's required pipeline on this exact proposal
      --json       Emit versioned JSON instead of human-readable output
  -h, --help       Print help
```


## `ravel project snapshot abort`

```text
Abort an unpublished proposal without deleting retention roots

Usage: ravel project snapshot abort [OPTIONS] <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot show`

```text
Show a Snapshot by published ref, tracking:NAME, or exact ID

Usage: ravel project snapshot show [OPTIONS] [SELECTOR]

Arguments:
  [SELECTOR]  [default: main]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot fork`

```text
Create a new ref pointing to an already published Snapshot

Usage: ravel project snapshot fork [OPTIONS] --from <FROM> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --from <FROM>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project snapshot tracking`

```text
List explicitly fetched upstream Snapshots without mixing in published refs

Usage: ravel project snapshot tracking [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project snapshot refs`

```text
List the Project's published Snapshot refs

Usage: ravel project snapshot refs [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 50]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project snapshot list`

```text
List recently published Snapshots

Usage: ravel project snapshot list [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project snapshot history`

```text
Query one published ancestry with optional exact component or path filters

Usage: ravel project snapshot history [OPTIONS] [TARGET]

Arguments:
  [TARGET]  [default: main]

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --since <SINCE>          
      --component <COMPONENT>  
      --json                   Emit versioned JSON instead of human-readable output
      --path <PATH>            
      --content                
      --limit <LIMIT>          [default: 50]
  -h, --help                   Print help
```


## `ravel project snapshot history-page`

```text
Page over exact first-parent ancestry without scanning the whole history

Usage: ravel project snapshot history-page [OPTIONS] [ANCHOR]

Arguments:
  [ANCHOR]  Begin at this ref or exact retained Snapshot. Resume using the returned exact ID [default: main]

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --component <COMPONENT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --path <PATH>
          
      --content
          
      --paths-from <PATHS_FROM>
          Select any of the exact mounted paths in a UTF-8 file, one per line
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Maximum input bytes for the literal path manifest (default 1 MiB)
      --contains-commit <CONTAINS_COMMIT>
          Filter by an exact native Commit included in the named component's history
      --limit <LIMIT>
          Maximum matching rows to display [default: 50]
      --scan <SCAN>
          Maximum history rows to examine before returning an exact continuation [default: 512]
  -h, --help
          Print help
```


## `ravel project snapshot evidence`

```text
Show recorded local Runs, outputs, and releases for an exact Snapshot

Usage: ravel project snapshot evidence [OPTIONS] [TARGET]

Arguments:
  [TARGET]  [default: main]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 20]
      --json           Emit versioned JSON instead of human-readable output
      --retained       Include retained inactive rollout generations
  -h, --help           Print help
```


## `ravel project snapshot query`

```text
Query exact published Snapshot sets across independent Project refs

Usage: ravel project snapshot query [OPTIONS] <EXPRESSION>

Arguments:
  <EXPRESSION>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --limit <LIMIT>  [default: 50]
      --json           Emit versioned JSON instead of human-readable output
  -h, --help           Print help
```


## `ravel project snapshot blame`

```text
Attribute lines at one composed path to exact first-parent Snapshots

Usage: ravel project snapshot blame [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --from <FROM>    [default: main]
      --json           Emit versioned JSON instead of human-readable output
      --limit <LIMIT>  [default: 512]
  -h, --help           Print help
```


## `ravel project snapshot diff`

```text
Compare files across the exact composed trees of published Snapshots

Usage: ravel project snapshot diff [OPTIONS] <FROM> <TO>

Arguments:
  <FROM>  
  <TO>    

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --patch
          Include bounded per-line edits
      --json
          Emit versioned JSON instead of human-readable output
      --name-only
          Report changed mounted names without opening file bodies
      --path <PATHS>
          Select one literal mounted file or directory prefix. May be repeated
      --paths-from <PATHS_FROM>
          Read literal mounted paths from a UTF-8 manifest; "-" reads stdin
      --paths-byte-budget <PATHS_BYTE_BUDGET>
          Admit this many manifest bytes (default: 1048576)
  -h, --help
          Print help
```


## `ravel project snapshot compare`

```text
Compare exact histories, pins and effective content identities

Usage: ravel project snapshot compare [OPTIONS] <LEFT> <RIGHT>

Arguments:
  <LEFT>   
  <RIGHT>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project bisect`

```text
Find a Project regression boundary from exact Runs; execute probes only on explicit request

Usage: ravel project bisect [OPTIONS] --good <GOOD> --bad <BAD> --task <TASK> --run <RUNS>

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --good <GOOD>                  
      --bad <BAD>                    
      --json                         Emit versioned JSON instead of human-readable output
      --task <TASK>                  
      --run <RUNS>                   
      --probe <PROBE>                Authorize execution in private inputs using the same provider as the existing evidence [possible values: trusted-host, docker]
      --pipeline <PIPELINE>          Pipeline file in the published probe Snapshot, relative to its component
      --component <COMPONENT>        
      --probe-budget <PROBE_BUDGET>  Maximum number of additional Runs; default 4, maximum 12
  -h, --help                         Print help
```


## `ravel project bisect-composition`

```text
Test controlled combinations of published component pins in an independent ledger

Usage: ravel project bisect-composition [OPTIONS] --good <GOOD> --bad <BAD> --task <TASK> --run <RUNS> --pipeline <PIPELINE> --component <COMPONENT> --provider <PROVIDER> --into <INTO>

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --good <GOOD>            
      --bad <BAD>              
      --json                   Emit versioned JSON instead of human-readable output
      --task <TASK>            
      --run <RUNS>             
      --pipeline <PIPELINE>    
      --component <COMPONENT>  
      --provider <PROVIDER>    Explicitly run the pinned pipeline using the same provider as the accepted anchors [possible values: trusted-host, docker]
      --adaptive               Prefer adaptive candidates instead of ordered subsets up to the Run budget
      --disjoint               Seek additional disjoint witnesses after narrowing the first failure
      --resume                 Reuse checked observations in this exact independent ledger
      --budget <BUDGET>        Maximum total fresh Runs, counting every replicate (default: 12) [default: 12]
      --repeats <REPEATS>      Fresh observations per candidate before classifying consistent results [default: 2]
      --verdict <VERDICT>      Advisory verdict scope: run (default) or task [default: run]
      --recommend              Report the largest observed passing candidate as exact advisory pins
      --compact-ledger         Discard private checkouts after conclusive Runs; keep evidence and inconclusive checkouts
      --into <INTO>            New independent directory for the plan, report, and all experimental Runs
  -h, --help                   Print help
```


## `ravel project trace-change`

```text
Trace an exact component edit and its fix across retained Project Snapshots

Usage: ravel project trace-change [OPTIONS] --component <COMPONENT> --commit <COMMIT>

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --component <COMPONENT>  Component name or UUID whose repository holds the Commit
      --commit <COMMIT>        Exact Commit whose change (difference from its first parent) to trace
      --json                   Emit versioned JSON instead of human-readable output
      --fix <FIX>              Also trace a fix; a Snapshot is exposed when it carries the change but not the fix
      --from <FROM>            First-parent Snapshot history to start from [default: main]
      --scan <SCAN>            [default: 256]
      --plan                   Preview an in-memory replay of the change onto each pin that lacks it
      --budget <BUDGET>        Distinct component Commits the trace may examine [default: 200000]
  -h, --help                   Print help
```


## `ravel project backport-status`

```text
Compare release and upstream component histories for exact backport copies

Usage: ravel project backport-status [OPTIONS] --release <RELEASE>

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --release <RELEASE>    Snapshot whose component histories should carry the upstream changes
      --json                 Emit versioned JSON instead of human-readable output
      --upstream <UPSTREAM>  [default: main]
      --only <ONLY>          Show only rows with these statuses (copied, contained, reverted, partial, missing)
      --plan                 Preview an in-memory replay of each Commit that is not fully present
      --budget <BUDGET>      [default: 50000]
  -h, --help                 Print help
```


## `ravel project artifact-lineage`

```text
Follow exact artifact content backwards through recorded Project evidence

Usage: ravel project artifact-lineage [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --limit <LIMIT>          [default: 20]
      --after-run <AFTER_RUN>  Continue after the exact artifact Run link returned on the previous page
      --json                   Emit versioned JSON instead of human-readable output
      --history                Also consider inactive retained rollout generations, within a bounded scan
  -h, --help                   Print help
```


## `ravel project inspect-bundle`

```text
Inspect declared Project bundle refs, Snapshots and scope without a restore

Usage: ravel project inspect-bundle [OPTIONS] <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project check-bundle`

```text
Check every object and exact Snapshot pin without creating recovery repositories

Usage: ravel project check-bundle [OPTIONS] <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --byte-budget <BYTE_BUDGET>
          
      --json
          Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>
          
      --metadata-budget <METADATA_BUDGET>
          Bound retained record metadata per independent repository, excluding the header and typed index
  -h, --help
          Print help
```


## `ravel project recover-bundle-paths`

```text
Recover exact mounted files without restoring an entire Project bundle

Usage: ravel project recover-bundle-paths [OPTIONS] --expect-project <EXPECT_PROJECT> --expect-snapshot <EXPECT_SNAPSHOT> --path <PATH> --into <INTO> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-project <EXPECT_PROJECT>
          
      --expect-snapshot <EXPECT_SNAPSHOT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --component <COMPONENT>
          Select paths relative to one component; omit for mounted Project paths
      --path <PATH>
          
      --into <INTO>
          
      --byte-budget <BYTE_BUDGET>
          Bound bytes read for the selected Commit, Trees and Blobs
      --object-budget <OBJECT_BUDGET>
          Bound record headers scanned per pass across the selected repositories
      --decode-byte-budget <DECODE_BYTE_BUDGET>
          Limit decoded input per compact pass or total framed read (separate from selected output)
      --metadata-budget <METADATA_BUDGET>
          Limit compact planning metadata or framed directory and prefix admission
  -h, --help
          Print help
```


## `ravel project inspect-release-archive`

```text
Read an offline release manifest and estimate required budgets without opening its payloads

Usage: ravel project inspect-release-archive [OPTIONS] <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```

