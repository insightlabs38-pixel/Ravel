# `ravel project`, part 3

[All `project` reference sections](project.md)

## `ravel project compare-release-archives`

```text
Compare independently pinned offline release manifests without reading source or outputs

Usage: ravel project compare-release-archives [OPTIONS] --expect-before <EXPECT_BEFORE> --expect-after <EXPECT_AFTER> <BEFORE> <AFTER>

Arguments:
  <BEFORE>  
  <AFTER>   

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --expect-before <EXPECT_BEFORE>  
      --expect-after <EXPECT_AFTER>    
      --json                           Emit versioned JSON instead of human-readable output
      --service <SERVICE>              Also compare exact output paths, modes, and Blob identities for this service
  -h, --help                           Print help
```


## `ravel project restore-release-source`

```text
Recover pinned native source without requiring or verifying archived outputs

Usage: ravel project restore-release-source [OPTIONS] --expect <EXPECT> --into <INTO> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --packed-source
          
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
  -h, --help
          Print help
```


## `ravel project verify-release-archive`

```text
Verify a static release archive offline and optionally restore only its native source

Usage: ravel project verify-release-archive [OPTIONS] <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --restore-project <RESTORE_PROJECT>
          
      --packed-source
          Stream verified source directly into packed independent repository pools
      --artifact-budget <ARTIFACT_BUDGET>
          Explicit logical artifact admission for a large archive
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
  -h, --help
          Print help
```


## `ravel project export-release-outputs`

```text
Restore exact selected output files from a release content bank, without a Runtime

Usage: ravel project export-release-outputs [OPTIONS] --expect <EXPECT> --artifact <ARTIFACT> --into <INTO> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --artifact <ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --into <INTO>
          
      --select <PATHS>
          Select exact output paths; omit to restore all files of the artifact
      --artifact-budget <ARTIFACT_BUDGET>
          Explicit logical byte budget for the selected files
  -h, --help
          Print help
```


## `ravel project preview-release-archive`

```text
Serve verified outputs from an exact offline release, without loading its source

Usage: ravel project preview-release-archive [OPTIONS] --expect <EXPECT> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --service <SERVICES>
          
      --port <PORT>
          [default: 0]
      --requests <REQUESTS>
          Stop serving after this many requests
      --artifact-budget <ARTIFACT_BUDGET>
          
  -h, --help
          Print help
```


## `ravel project preview-rollout-backup`

```text
Serve exact older rollout output as static files, without source or a Runtime

Usage: ravel project preview-rollout-backup [OPTIONS] --expect <EXPECT> --service <SERVICES> <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --service <SERVICES>
          Select an exact service to serve; repeat for additional routes
      --port <PORT>
          [default: 0]
      --requests <REQUESTS>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Logical bytes across all selected routes, default 32 MiB
  -h, --help
          Print help
```


## `ravel project rebuild-release-archive`

```text
Rebuild an independently pinned offline static release and compare its task outputs

Usage: ravel project rebuild-release-archive [OPTIONS] --expect <EXPECT> <ARCHIVE>

Arguments:
  <ARCHIVE>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect <EXPECT>
          
      --component <COMPONENT>
          Optional explicit component. Omit both selectors to find the exact archived config Blob
      --json
          Emit versioned JSON instead of human-readable output
      --pipeline <PIPELINE>
          
      --plan
          Verify inputs and list requirements without executing a build
      --target-platform <TARGET_PLATFORM>
          Preview prerequisites for a different platform without executing on it [possible values: linux, macos, windows]
      --service <SERVICES>
          Rebuild only these exact archived services and their task dependencies
      --trusted-host
          Run tasks directly on this host. An explicit trust decision, not a sandbox
      --docker
          Run each task in a Docker container instead of on the host
      --artifact-budget <ARTIFACT_BUDGET>
          
      --source-only
          Compare rebuilt output against the exact archived manifest without reading original output bodies
      --output-budget <OUTPUT_BUDGET>
          
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
      --packed-source
          Reconstruct the archived source in private packed repository pools
      --failure-logs
          Include bounded stdout and stderr suffixes from failed tasks; may contain sensitive output
      --max-output-differences <MAX_OUTPUT_DIFFERENCES>
          Limit detailed changed-path rows across all services (counts remain exact) [default: 128]
  -h, --help
          Print help
```


## `ravel project preview-proposal`

```text
Build and serve a private preview of an exact prepared proposal

Usage: ravel project preview-proposal [OPTIONS] --pipeline <PIPELINE> --component <COMPONENT> --task <TASK> <OPERATION>

Arguments:
  <OPERATION>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --pipeline <PIPELINE>            
      --component <COMPONENT>          
      --json                           Emit versioned JSON instead of human-readable output
      --task <TASK>                    
      --focused                        Run only this output task and its declared dependencies in isolated checkouts
      --trusted-host                   Run tasks directly on this host. An explicit trust decision, not a sandbox
      --docker                         Run each task in a Docker container instead of on the host
      --port <PORT>                    [default: 0]
      --requests <REQUESTS>            Stop serving after this many requests
      --serve-for <SERVE_FOR>          Stop admitting requests this many seconds after the preview is ready
      --evidence <EVIDENCE>            Keep the non-authoritative preview ledger in a new independent directory
      --output-budget <OUTPUT_BUDGET>  Maximum captured artifact bytes for each task
      --spool-budget <SPOOL_BUDGET>    Keep verified preview bodies on disk under this logical byte budget
  -h, --help                           Print help
```


## `ravel project doctor`

```text
Verify one published Snapshot ancestry, its bindings and exact native retention

Usage: ravel project doctor [OPTIONS] [SNAPSHOT]

Arguments:
  [SNAPSHOT]  

Options:
      --all-refs                       Check every published ref and deduplicate its shared ancestry
      --at <AT>                        Directory from which to resolve repository and project context
      --deep                           
      --json                           Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>  Maximum typed objects across all verified repositories
      --runtime                        Report recorded CI and rollout state without starting or probing anything
      --artifact-storage               Include local artifact storage and its recorded deployment roles
      --artifact-deep                  Verify exact artifact bytes instead of just observing their envelopes
      --storage                        Observe physical object pools bound to one exact published Snapshot
  -h, --help                           Print help
```


## `ravel project release-plan`

```text
Verify one full Run and show a coherent multi-service release plan without deploying

Usage: ravel project release-plan [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --run <RUN>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Admit this aggregate logical artifact count before reading release bodies
  -h, --help
          Print help
```


## `ravel project release-compare`

```text
Compare recorded release inputs and service dependencies without starting anything

Usage: ravel project release-compare [OPTIONS] --before-snapshot <BEFORE_SNAPSHOT> --before-run <BEFORE_RUN> --after-snapshot <AFTER_SNAPSHOT> --after-run <AFTER_RUN> <BEFORE> <AFTER>

Arguments:
  <BEFORE>  Prior release specification
  <AFTER>   New release specification

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --before-snapshot <BEFORE_SNAPSHOT>
          
      --before-run <BEFORE_RUN>
          
      --json
          Emit versioned JSON instead of human-readable output
      --after-snapshot <AFTER_SNAPSHOT>
          
      --after-run <AFTER_RUN>
          
  -h, --help
          Print help
```


## `ravel project release-preflight`

```text
Exercise exact trusted backend startup without activating a rollout

Usage: ravel project release-preflight [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> <INPUT>

Arguments:
  <INPUT>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>  
      --json                 Emit versioned JSON instead of human-readable output
      --run <RUN>            
  -h, --help                 Print help
```


## `ravel project release-preflight-recover`

```text
Remove interrupted preflight containers without touching serving routes

Usage: ravel project release-preflight-recover [OPTIONS]

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project rollout`

```text
Manage a coherent generation of loopback static Project services

Usage: ravel project rollout [OPTIONS] <COMMAND>

Commands:
  trace              Explain the exact source pins and task outputs of recorded generations
  trace-pin          Find recorded deployments containing one exact independent repository Commit
  trace-change-set   Find recorded generations containing every exact pin from a published Change Set
  trace-artifact     Page through recorded deployment generations that use an exact artifact ID
  init               
  init-backend       Register a coherent local OCI Project rollout on a loopback port
  status             
  backup-artifacts   Archive an exact generation's verified service outputs without copying source
  export-generation  Archive an exact static generation's native source, pipeline and verified outputs
  retry              Recheck the exact failed desired generation without creating another generation
  promote            
  promote-latest     Promote the newest full success for one exact Snapshot and explicitly selected pipeline
  follow             Follow one published Project ref and exact pipeline while the supervisor is running
  follow-status      
  unfollow           Stop automatic promotion without changing the desired or serving generation
  promote-signed     Promote only after verifying the exact release against an explicit key or local trust policy
  rollback           
  serve              
  supervise          Run a followed rollout and its exact trusted CI watch together
  serve-backend      Run all backends together behind one loopback listener
  help               Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project rollout trace`

```text
Explain the exact source pins and task outputs of recorded generations

Usage: ravel project rollout trace [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --generation <GENERATION>  
      --deep                     Read and verify retained artifact payload bytes
      --json                     Emit versioned JSON instead of human-readable output
  -h, --help                     Print help
```


## `ravel project rollout trace-pin`

```text
Find recorded deployments containing one exact independent repository Commit

Usage: ravel project rollout trace-pin [OPTIONS] --repository <REPOSITORY> --commit <COMMIT>

Options:
      --at <AT>                  Directory from which to resolve repository and project context
      --repository <REPOSITORY>  
      --commit <COMMIT>          
      --json                     Emit versioned JSON instead of human-readable output
      --contains                 Match if an exact component pin contains this native Commit in its history
      --carries                  Also match exact copies of the Commit's change (cherry-picks, squashes) not reverted afterwards, by patch identity
      --retained                 Also inspect inactive retained generations
      --after <AFTER>            Continue after the generation ID returned by the preceding page
      --scan <SCAN>              Maximum generation records to inspect on this page [default: 128]
      --limit <LIMIT>            Maximum matches to return on this page [default: 20]
  -h, --help                     Print help
```


## `ravel project rollout trace-change-set`

```text
Find recorded generations containing every exact pin from a published Change Set

Usage: ravel project rollout trace-change-set [OPTIONS] <CHANGE_SET>

Arguments:
  <CHANGE_SET>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --retained       
      --after <AFTER>  
      --json           Emit versioned JSON instead of human-readable output
      --scan <SCAN>    [default: 128]
      --limit <LIMIT>  [default: 20]
  -h, --help           Print help
```


## `ravel project rollout trace-artifact`

```text
Page through recorded deployment generations that use an exact artifact ID

Usage: ravel project rollout trace-artifact [OPTIONS] <ARTIFACT>

Arguments:
  <ARTIFACT>  

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --retained       Include inactive retained generations
      --after <AFTER>  Continue after the generation ID returned by the preceding page
      --json           Emit versioned JSON instead of human-readable output
      --scan <SCAN>    Maximum generation records to inspect [default: 128]
      --limit <LIMIT>  Maximum matching generations to return, with all matching services [default: 20]
  -h, --help           Print help
```


## `ravel project rollout init`

```text
Usage: ravel project rollout init [OPTIONS] --port <PORT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --port <PORT>                  
      --json                         Emit versioned JSON instead of human-readable output
      --spool-budget <SPOOL_BUDGET>  Verify and serve each generation from disk within this logical byte budget
  -h, --help                         Print help
```


## `ravel project rollout init-backend`

```text
Register a coherent local OCI Project rollout on a loopback port

Usage: ravel project rollout init-backend [OPTIONS] --port <PORT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --port <PORT>  
      --json         Emit versioned JSON instead of human-readable output
  -h, --help         Print help
```


## `ravel project rollout status`

```text
Usage: ravel project rollout status [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project rollout backup-artifacts`

```text
Archive an exact generation's verified service outputs without copying source

Usage: ravel project rollout backup-artifacts [OPTIONS] --generation <GENERATION> --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --generation <GENERATION>
          
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --artifact-budget <ARTIFACT_BUDGET>
          Aggregate distinct logical output bytes, default 512 MiB
  -h, --help
          Print help
```


## `ravel project rollout export-generation`

```text
Archive an exact static generation's native source, pipeline and verified outputs

Usage: ravel project rollout export-generation [OPTIONS] --generation <GENERATION> --into <INTO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --generation <GENERATION>
          
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --artifact-budget <ARTIFACT_BUDGET>
          Explicit logical artifact bytes for this archive (independent of serving storage)
      --body-bank
          Store each verified Blob once, separate from logical paths and modes
      --compact-source
          Always use compatibility compact source instead of considering family framing
      --source-byte-budget <SOURCE_BYTE_BUDGET>
          Admit this many decoded historical source object bytes (default: 2 GiB)
      --source-wire-budget <SOURCE_WIRE_BUDGET>
          Admit this many encoded sealed source archive bytes (default: 3 GiB)
      --source-object-budget <SOURCE_OBJECT_BUDGET>
          Independently admit typed source objects across all pinned repositories
  -h, --help
          Print help
```


## `ravel project rollout retry`

```text
Recheck the exact failed desired generation without creating another generation

Usage: ravel project rollout retry [OPTIONS] --expect <EXPECT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
  -h, --help             Print help
```


## `ravel project rollout promote`

```text
Usage: ravel project rollout promote [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> <NAME> <INPUT>

Arguments:
  <NAME>   
  <INPUT>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>  
      --json                 Emit versioned JSON instead of human-readable output
      --run <RUN>            
      --expect <EXPECT>      
  -h, --help                 Print help
```


## `ravel project rollout promote-latest`

```text
Promote the newest full success for one exact Snapshot and explicitly selected pipeline

Usage: ravel project rollout promote-latest [OPTIONS] --snapshot <SNAPSHOT> --pipeline <PIPELINE> <NAME> <INPUT>

Arguments:
  <NAME>   
  <INPUT>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>  
      --json                 Emit versioned JSON instead of human-readable output
      --pipeline <PIPELINE>  
      --expect <EXPECT>      
  -h, --help                 Print help
```


## `ravel project rollout follow`

```text
Follow one published Project ref and exact pipeline while the supervisor is running

Usage: ravel project rollout follow [OPTIONS] --pipeline <PIPELINE> <NAME> <INPUT>

Arguments:
  <NAME>   
  <INPUT>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --ref <REFERENCE>      [default: main]
      --json                 Emit versioned JSON instead of human-readable output
      --pipeline <PIPELINE>  
      --expect <EXPECT>      
  -h, --help                 Print help
```


## `ravel project rollout follow-status`

```text
Usage: ravel project rollout follow-status [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project rollout unfollow`

```text
Stop automatic promotion without changing the desired or serving generation

Usage: ravel project rollout unfollow [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel project rollout promote-signed`

```text
Promote only after verifying the exact release against an explicit key or local trust policy

Usage: ravel project rollout promote-signed [OPTIONS] --snapshot <SNAPSHOT> --run <RUN> --signature <SIGNATURE> <NAME> <INPUT>

Arguments:
  <NAME>   
  <INPUT>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --snapshot <SNAPSHOT>    
      --json                   Emit versioned JSON instead of human-readable output
      --run <RUN>              
      --expect <EXPECT>        
      --public <PUBLIC>        Trust this exact public key for this verification
      --trust <TRUST>          Apply a local key, scope and statement-type allowlist
      --signature <SIGNATURE>  
  -h, --help                   Print help
```


## `ravel project rollout rollback`

```text
Usage: ravel project rollout rollback [OPTIONS] --expect <EXPECT> --to <TO> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --expect <EXPECT>  
      --json             Emit versioned JSON instead of human-readable output
      --to <TO>          
  -h, --help             Print help
```


## `ravel project rollout serve`

```text
Usage: ravel project rollout serve [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>              Directory from which to resolve repository and project context
      --requests <REQUESTS>  Stop serving after this many requests
      --json                 Emit versioned JSON instead of human-readable output
  -h, --help                 Print help
```


## `ravel project rollout supervise`

```text
Run a followed rollout and its exact trusted CI watch together

Usage: ravel project rollout supervise [OPTIONS] --component <COMPONENT> <NAME> <PATH>

Arguments:
  <NAME>  
  <PATH>  

Options:
      --at <AT>                 Directory from which to resolve repository and project context
      --component <COMPONENT>   
      --json                    Emit versioned JSON instead of human-readable output
      --trusted-host            Run tasks directly on this host. An explicit trust decision, not a sandbox
      --docker                  Run each task in a Docker container instead of on the host
      --trusted-docker-backend  Use the configured digest-pinned OCI backend; never auto-detect trusted execution
      --requests <REQUESTS>     Stop after this many HTTP requests and drain the current Run
      --drain-on-stdin          Drain on the first readable stdin byte or EOF; intended for a launcher-owned pipe
  -h, --help                    Print help
```


## `ravel project rollout serve-backend`

```text
Run all backends together behind one loopback listener

Usage: ravel project rollout serve-backend [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --trusted-docker
          
      --json
          Emit versioned JSON instead of human-readable output
      --requests <REQUESTS>
          Stop the foreground listener after this many requests
      --health-fallback <HEALTH_FALLBACK>
          On post-activation health failure, serve exactly this DESIRED:RECOVERY pair
      --prewarm-recovery
          Keep one verified recovery generation ready while the exact desired generation is healthy
  -h, --help
          Print help
```


## `ravel project frame-bundle`

```text
Reframe an exact raw Project bundle for selective file recovery

Usage: ravel project frame-bundle [OPTIONS] --into <INTO> <INPUT>

Arguments:
  <INPUT>  Existing raw or family-framed Project archive, according to the command

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          Write to a new archive path without replacing an existing file
      --byte-budget <BYTE_BUDGET>
          Admit this many exact decoded native object bytes
      --json
          Emit versioned JSON instead of human-readable output
      --object-budget <OBJECT_BUDGET>
          Bound the number of typed records in the complete archive
      --directory-budget <DIRECTORY_BUDGET>
          Limit the decoded frame directory independently of payload admission
      --reconstruction-metadata <RECONSTRUCTION_METADATA>
          Bound retained reconstruction index and verifier metadata
      --placement-work <PLACEMENT_WORK>
          Bound path-discovery work before writing the new representation
  -h, --help
          Print help
```

