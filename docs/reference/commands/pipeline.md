# `ravel pipeline`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Inspect, run and attest explicit pinned pipeline definitions

Usage: ravel pipeline [OPTIONS] <COMMAND>

Commands:
  run-gitlinks                Run explicitly trusted host tasks using a pinned native source with offline Gitlink donors
  run-lfs                     Run a pinned pipeline with explicitly hydrated local Git LFS paths
  validate                    Parse and validate a pinned pipeline without executing it
  impact                      Explain task impact from an exact immutable baseline, without running commands
  merge-plan                  Preview schema-aware three-way integration of a committed Ravel pipeline
  bisect                      Locate an observed regression on one repository first-parent path
  run                         Run exact pinned source with an explicitly authorized provider
  watch                       Run full CI for newly observed published Project tips under one exact pipeline
  status                      Inspect a durable Run and its attempts
  compare                     Compare exact recorded Run inputs and attempts without running or validating anything
  list                        List recent Run receipts
  cancel                      Request cooperative cancellation from an active runner
  logs                        Read a capped task output stream
  cache-report                Explain recorded isolated host cache replays and misses for a Run
  artifacts                   List artifact content identities and task provenance
  artifact-lineage            Follow an exact artifact back to native Runs, pins and standalone deployments
  artifact-census             Observe the local runtime artifact store without reclaiming anything
  artifact-pin                Pin an exact verified artifact independently of its Run or deployment
  artifact-pin-set            Atomically create, retarget, or remove independently retained outputs
  artifact-pins               Observe a page of explicit artifact retention pins
  artifact-unpin              Remove only the named, exactly matched retention pin. Keep all bytes
  backup-artifact-pins        Independently back up an explicit set of Runtime artifact pins
  verify-artifact-pin-backup  Verify every declared body in a standalone artifact pin backup
  recover-artifact-pin        Recover one named exact artifact without accessing its original Runtime
  import-artifact-pin         Import one backed-up artifact as retained content, not a Run or deployment
  import-artifact-pins        Import every verified artifact pin in one transaction, without importing Runs
  export-artifact             Export exact verified artifact files without replacing an existing destination
  artifact-file               Extract exact bytes into an ordinary file, without applying the recorded mode
  preview                     Serve a verified static artifact on a loopback listener
  preview-composed            Preview disjoint verified artifacts on loopback with one private disk spool
  retire-capture              Plan or retire one exact successful Run's private capture; retain artifacts and logs
  recover                     Mark a stopped runner interrupted; does not replay commands
  help                        Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pipeline run-gitlinks`

```text
Run explicitly trusted host tasks using a pinned native source with offline Gitlink donors

Usage: ravel pipeline run-gitlinks [OPTIONS] --bind <BINDINGS> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <FROM>
          Full exact native Commit, never the worktree or an implicit Git ref
      --json
          Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>
          Full published Project Snapshot ID; donor paths are relative to its mounts
      --component <COMPONENT>
          Name of the Project component holding the pipeline definition
      --bind <BINDINGS>
          Supply the exact independent repository for each Gitlink as PATH=LOCAL_GIT_REPOSITORY
      --trusted-host
          Required authorization for code running on the host, not a sandbox
      --scratch <SCRATCH>
          Independent scratch parent on the Runtime filesystem; defaults to the repo parent
      --donor-byte-budget <DONOR_BYTE_BUDGET>
          Maximum decoded approved donor bytes (default: 512 MiB)
      --large-blob-budget <LARGE_BLOB_BUDGET>
          Admit oversized Git donor Blobs under this separate byte budget
      --output-byte-budget <OUTPUT_BYTE_BUDGET>
          
  -h, --help
          Print help
```


## `ravel pipeline run-lfs`

```text
Run a pinned pipeline with explicitly hydrated local Git LFS paths

Usage: ravel pipeline run-lfs [OPTIONS] --lfs-objects <LFS_OBJECTS> --hydrate <HYDRATE> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <FROM>
          Full native Commit for a standalone repository
      --json
          Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>
          Full published Project Snapshot ID. Mount paths are relative to its composition
      --component <COMPONENT>
          Name of the Project component holding the pipeline definition
      --lfs-objects <LFS_OBJECTS>
          An explicitly approved local LFS object directory. Never fetches
      --hydrate <HYDRATE>
          Replace only these named root-relative paths in the private checkout
      --trusted-host
          Required authorization for code running on the host, not a sandbox
      --scratch <SCRATCH>
          Independent scratch parent on the Runtime filesystem; defaults to the repo parent
      --lfs-byte-budget <LFS_BYTE_BUDGET>
          Maximum logical bytes of selected LFS data (default: 512 MiB)
      --output-byte-budget <OUTPUT_BYTE_BUDGET>
          
  -h, --help
          Print help
```


## `ravel pipeline validate`

```text
Parse and validate a pinned pipeline without executing it

Usage: ravel pipeline validate [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --from <FROM>            Repository revision whose committed pipeline and source to use (default: the current commit)
      --json                   Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>    Project Snapshot ref or ID whose pinned components to use (requires --component)
      --proposal <PROPOSAL>    Prepared Project proposal operation ID to use (requires --component)
      --component <COMPONENT>  Project component whose pinned source holds the pipeline file
  -h, --help                   Print help
```


## `ravel pipeline impact`

```text
Explain task impact from an exact immutable baseline, without running commands

Usage: ravel pipeline impact [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --from <FROM>                    Repository revision whose committed pipeline and source to use (default: the current commit)
      --json                           Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>            Project Snapshot ref or ID whose pinned components to use (requires --component)
      --proposal <PROPOSAL>            Prepared Project proposal operation ID to use (requires --component)
      --component <COMPONENT>          Project component whose pinned source holds the pipeline file
      --baseline <BASELINE>            Required for published sources; a prepared proposal always uses its recorded parent
      --observed-from <OBSERVED_FROM>  Use one fresh successful exact baseline Run as positive dependency evidence
      --depfile <TASK=OUTPUT>          Observe this declared task output as a supported compiler depfile
  -h, --help                           Print help
```


## `ravel pipeline merge-plan`

```text
Preview schema-aware three-way integration of a committed Ravel pipeline

Usage: ravel pipeline merge-plan [OPTIONS] --base <BASE> --ours <OURS> --theirs <THEIRS> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --base <BASE>      
      --json             Emit versioned JSON instead of human-readable output
      --ours <OURS>      
      --theirs <THEIRS>  
  -h, --help             Print help
```


## `ravel pipeline bisect`

```text
Locate an observed regression on one repository first-parent path

Usage: ravel pipeline bisect [OPTIONS] --good <GOOD> --bad <BAD> --task <TASK> --run <RUNS>

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --good <GOOD>                  
      --bad <BAD>                    
      --json                         Emit versioned JSON instead of human-readable output
      --task <TASK>                  
      --run <RUNS>                   
      --probe <PROBE>                Execute additional exact probes under the provider recorded in the endpoint Runs [possible values: trusted-host, docker]
      --pipeline <PIPELINE>          Tracked pipeline path, relative to the repository root
      --probe-budget <PROBE_BUDGET>  Maximum additional Runs; default 4, maximum 12
  -h, --help                         Print help
```


## `ravel pipeline run`

```text
Run exact pinned source with an explicitly authorized provider

Usage: ravel pipeline run [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --from <FROM>
          Repository revision whose committed pipeline and source to use (default: the current commit)
      --json
          Emit versioned JSON instead of human-readable output
      --snapshot <SNAPSHOT>
          Project Snapshot ref or ID whose pinned components to use (requires --component)
      --proposal <PROPOSAL>
          Prepared Project proposal operation ID to use (requires --component)
      --component <COMPONENT>
          Project component whose pinned source holds the pipeline file
      --trusted-host
          Run trusted commands directly on this host; not a sandbox
      --docker
          Use pinned Docker tasks rather than host execution
      --restricted-static
          Run a pinned local static helper with explicit Linux filesystem/socket restrictions
      --output-budget <OUTPUT_BUDGET>
          Maximum logical bytes per captured task output. Defaults to 512 MiB
      --focus-from <FOCUS_FROM>
          Run the conservative impact set only; never creates full validation evidence
      --observed-from <OBSERVED_FROM>
          Widen a focused Run using this exact fresh baseline Run's compiler outputs
      --depfile <TASK=OUTPUT>
          Use one declared compiler dependency output per selected task
      --reuse
          Reuse verified outputs only for an explicitly deterministic single OCI task
      --reuse-scoped
          Run a deterministic OCI task with only its declared inputs mounted
      --host-cache-scope <HOST_CACHE_SCOPE>
          Reuse verified outputs under a local operator's explicit toolchain scope, not as validation
      --host-cache-observe
          Retain best-effort cache-miss reasons for an isolated trusted-host Run
      --host-cache-from-project <HOST_CACHE_FROM_PROJECT>
          Read eligible fresh outputs from one other explicitly trusted local Project
      --host-cache-capsule <HOST_CACHE_CAPSULE>
          Use trusted signed isolated-action capsules from another Project (repeatable)
      --host-cache-capsule-key <HOST_CACHE_CAPSULE_KEY>
          Public key independently trusted to sign the selected capsule
      --host-cache-capsule-project <HOST_CACHE_CAPSULE_PROJECT>
          Exact producer Project UUID trusted for this capsule
      --retry-of <RETRY_OF>
          Start a fresh full Run from the exact inputs of a failed, interrupted or cancelled Run
  -h, --help
          Print help
```


## `ravel pipeline watch`

```text
Run full CI for newly observed published Project tips under one exact pipeline

Usage: ravel pipeline watch [OPTIONS] --component <COMPONENT> --pipeline <PIPELINE> <PATH>

Arguments:
  <PATH>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --component <COMPONENT>  
      --json                   Emit versioned JSON instead of human-readable output
      --ref <REFERENCE>        [default: main]
      --pipeline <PIPELINE>    
      --trusted-host           Trust native code in every observed Snapshot on this Project ref
      --docker                 Run only digest-pinned Docker tasks, never on the host
      --once                   Observe the current tip and exit, for a foreground check or external scheduler
  -h, --help                   Print help
```


## `ravel pipeline status`

```text
Inspect a durable Run and its attempts

Usage: ravel pipeline status [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --project          Select the enclosing Project's Runtime instead of the repository
      --json             Emit versioned JSON instead of human-readable output
      --ledger <LEDGER>  Inspect an independent Run ledger without opening a Project
  -h, --help             Print help
```


## `ravel pipeline compare`

```text
Compare exact recorded Run inputs and attempts without running or validating anything

Usage: ravel pipeline compare [OPTIONS] <BEFORE> <AFTER>

Arguments:
  <BEFORE>  
  <AFTER>   

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --project          Select the enclosing Project's Runtime instead of the repository
      --json             Emit versioned JSON instead of human-readable output
      --ledger <LEDGER>  Use an independent composition or preview evidence ledger
  -h, --help             Print help
```


## `ravel pipeline list`

```text
List recent Run receipts

Usage: ravel pipeline list [OPTIONS]

Options:
      --at <AT>          Directory from which to resolve repository and project context
      --limit <LIMIT>    [default: 20]
      --json             Emit versioned JSON instead of human-readable output
      --project          Select the enclosing Project's Runtime instead of the repository
      --ledger <LEDGER>  List an independent Run ledger without opening a Project
      --page             Emit the next cursor for paging through older Runs
      --before <BEFORE>  Continue from this exact Run ID, excluding it from the result
  -h, --help             Print help
```


## `ravel pipeline cancel`

```text
Request cooperative cancellation from an active runner

Usage: ravel pipeline cancel [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  Select the enclosing Project's Runtime instead of the repository
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```


## `ravel pipeline logs`

```text
Read a capped task output stream

Usage: ravel pipeline logs [OPTIONS] <ID> <TASK>

Arguments:
  <ID>    
  <TASK>  

Options:
      --at <AT>      Directory from which to resolve repository and project context
      --stderr       Read the task's standard error instead of standard output
      --json         Emit versioned JSON instead of human-readable output
      --tail <TAIL>  Return only the last N lines retained in this capped stream
      --project      Select the enclosing Project's Runtime instead of the repository
  -h, --help         Print help
```


## `ravel pipeline cache-report`

```text
Explain recorded isolated host cache replays and misses for a Run

Usage: ravel pipeline cache-report [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --against <AGAINST>  Explain observed action changes relative to this exact Run
      --at <AT>            Directory from which to resolve repository and project context
      --json               Emit versioned JSON instead of human-readable output
      --project            Select the enclosing Project's Runtime instead of the repository
  -h, --help               Print help
```


## `ravel pipeline artifacts`

```text
List artifact content identities and task provenance

Usage: ravel pipeline artifacts [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  Select the enclosing Project's Runtime instead of the repository
      --json     Emit versioned JSON instead of human-readable output
      --usage    Also report the observed storage of distinct outputs for this Run
  -h, --help     Print help
```


## `ravel pipeline artifact-lineage`

```text
Follow an exact artifact back to native Runs, pins and standalone deployments

Usage: ravel pipeline artifact-lineage [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>                Directory from which to resolve repository and project context
      --limit <LIMIT>          [default: 20]
      --after-run <AFTER_RUN>  Continue after the exact artifact Run link returned on the previous page
      --json                   Emit versioned JSON instead of human-readable output
      --history                Also consider inactive retained deployment generations
  -h, --help                   Print help
```


## `ravel pipeline artifact-census`

```text
Observe the local runtime artifact store without reclaiming anything

Usage: ravel pipeline artifact-census [OPTIONS]

Options:
      --at <AT>                        Directory from which to resolve repository and project context
      --project                        Read from the enclosing Project's Runtime instead of the repository
      --deep                           Also verify exact immutable payload bytes once per distinct Blob
      --json                           Emit versioned JSON instead of human-readable output
      --verify-budget <VERIFY_BUDGET>  Maximum distinct payload bytes admitted before deep verification. Defaults to 4 GiB
  -h, --help                           Print help
```


## `ravel pipeline artifact-pin`

```text
Pin an exact verified artifact independently of its Run or deployment

Usage: ravel pipeline artifact-pin [OPTIONS] <NAME> <ID>

Arguments:
  <NAME>  
  <ID>    

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes to verify. Defaults to 512 MiB
      --json
          Emit versioned JSON instead of human-readable output
  -h, --help
          Print help
```


## `ravel pipeline artifact-pin-set`

```text
Atomically create, retarget, or remove independently retained outputs

Usage: ravel pipeline artifact-pin-set [OPTIONS] <PLAN>

Arguments:
  <PLAN>  TOML plan with exact expected and new artifact identities

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum aggregate logical payload bytes to verify. Defaults to 512 MiB
      --json
          Emit versioned JSON instead of human-readable output
  -h, --help
          Print help
```


## `ravel pipeline artifact-pins`

```text
Observe a page of explicit artifact retention pins

Usage: ravel pipeline artifact-pins [OPTIONS]

Options:
      --at <AT>        Directory from which to resolve repository and project context
      --project        
      --json           Emit versioned JSON instead of human-readable output
      --limit <LIMIT>  [default: 100]
      --after <AFTER>  
  -h, --help           Print help
```


## `ravel pipeline artifact-unpin`

```text
Remove only the named, exactly matched retention pin. Keep all bytes

Usage: ravel pipeline artifact-unpin [OPTIONS] --expect-artifact <EXPECT_ARTIFACT> <NAME>

Arguments:
  <NAME>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-artifact <EXPECT_ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --project
          
  -h, --help
          Print help
```


## `ravel pipeline backup-artifact-pins`

```text
Independently back up an explicit set of Runtime artifact pins

Usage: ravel pipeline backup-artifact-pins [OPTIONS] --pin <PIN> --into <INTO>

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --pin <PIN>
          
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum distinct logical payload bytes, default 512 MiB
  -h, --help
          Print help
```


## `ravel pipeline verify-artifact-pin-backup`

```text
Verify every declared body in a standalone artifact pin backup

Usage: ravel pipeline verify-artifact-pin-backup [OPTIONS] <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-backup <EXPECT_BACKUP>
          Exact backup ID from an independent receipt, including its recorded origin
      --artifact-budget <ARTIFACT_BUDGET>
          
      --json
          Emit versioned JSON instead of human-readable output
  -h, --help
          Print help
```


## `ravel pipeline recover-artifact-pin`

```text
Recover one named exact artifact without accessing its original Runtime

Usage: ravel pipeline recover-artifact-pin [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> --into <INTO> <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --pin <PIN>
          
      --expect-artifact <EXPECT_ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-backup <EXPECT_BACKUP>
          Also bind the backup manifest and recorded origin to an independent receipt
      --into <INTO>
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes admitted for this selected output
      --select <FILES>
          Recover one exact relative file instead of the whole pinned artifact (repeatable)
  -h, --help
          Print help
```


## `ravel pipeline import-artifact-pin`

```text
Import one backed-up artifact as retained content, not a Run or deployment

Usage: ravel pipeline import-artifact-pin [OPTIONS] --pin <PIN> --expect-artifact <EXPECT_ARTIFACT> --expect-backup <EXPECT_BACKUP> <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --pin <PIN>
          
      --expect-artifact <EXPECT_ARTIFACT>
          
      --json
          Emit versioned JSON instead of human-readable output
      --expect-backup <EXPECT_BACKUP>
          Exact backup ID from an independent receipt
      --as <LOCAL_NAME>
          Use a distinct local pin name; defaults to the selected backup pin name
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes admitted for this selected output
  -h, --help
          Print help
```


## `ravel pipeline import-artifact-pins`

```text
Import every verified artifact pin in one transaction, without importing Runs

Usage: ravel pipeline import-artifact-pins [OPTIONS] --expect-backup <EXPECT_BACKUP> <BACKUP>

Arguments:
  <BACKUP>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-backup <EXPECT_BACKUP>
          Exact complete backup ID from an independently retained receipt
      --json
          Emit versioned JSON instead of human-readable output
      --prefix <PREFIX>
          Prefix every local pin name to keep sets from different sources separate
      --project
          
      --distinct-byte-budget <DISTINCT_BYTE_BUDGET>
          Maximum distinct decoded payload bytes admitted for the entire backup
  -h, --help
          Print help
```


## `ravel pipeline export-artifact`

```text
Export exact verified artifact files without replacing an existing destination

Usage: ravel pipeline export-artifact [OPTIONS] --into <INTO> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --project
          Read from the enclosing Project's Runtime instead of the repository
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum logical bytes to write. Defaults to 512 MiB
      --select <FILES>
          Export one exact relative file instead of the whole artifact (repeatable)
  -h, --help
          Print help
```


## `ravel pipeline artifact-file`

```text
Extract exact bytes into an ordinary file, without applying the recorded mode

Usage: ravel pipeline artifact-file [OPTIONS] --into <INTO> <ID> <PATH>

Arguments:
  <ID>    
  <PATH>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --into <INTO>
          
      --json
          Emit versioned JSON instead of human-readable output
      --project
          
      --artifact-budget <ARTIFACT_BUDGET>
          Maximum bytes of the one selected payload
  -h, --help
          Print help
```


## `ravel pipeline preview`

```text
Serve a verified static artifact on a loopback listener

Usage: ravel pipeline preview [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --run <RUN>                    Require the artifact to belong to one exact successful Run
      --json                         Emit versioned JSON instead of human-readable output
      --task <TASK>                  Verify this exact task's recorded output before opening the preview
      --port <PORT>                  [default: 0]
      --project                      Select the enclosing Project's Runtime instead of the repository
      --requests <REQUESTS>          Stop serving after this many requests
      --spool-budget <SPOOL_BUDGET>  Verify large assets into private scratch and stream them, within this byte budget
  -h, --help                         Print help
```


## `ravel pipeline preview-composed`

```text
Preview disjoint verified artifacts on loopback with one private disk spool

Usage: ravel pipeline preview-composed [OPTIONS] --mount <MOUNTS> --spool-budget <SPOOL_BUDGET>

Options:
      --at <AT>                      Directory from which to resolve repository and project context
      --mount <MOUNTS>               One route prefix and verified artifact ID: NAME=ARTIFACT_ID
      --json                         Emit versioned JSON instead of human-readable output
      --spool-budget <SPOOL_BUDGET>  
      --port <PORT>                  [default: 0]
      --project                      Select the enclosing Project's Runtime instead of the repository
      --requests <REQUESTS>          Stop serving after this many requests
  -h, --help                         Print help
```


## `ravel pipeline retire-capture`

```text
Plan or retire one exact successful Run's private capture; retain artifacts and logs

Usage: ravel pipeline retire-capture [OPTIONS] --expect-history <EXPECT_HISTORY> --expect-pipeline <EXPECT_PIPELINE> <ID>

Arguments:
  <ID>  

Options:
      --at <AT>
          Directory from which to resolve repository and project context
      --expect-history <EXPECT_HISTORY>
          Independently identify the Run's exact native Commit or Project Snapshot
      --expect-pipeline <EXPECT_PIPELINE>
          Independently identify the Run's immutable pipeline
      --json
          Emit versioned JSON instead of human-readable output
      --apply
          Verify retained artifacts and apply the retirement; otherwise inspect only
      --project
          Use the Project's Runtime
      --artifact-budget <ARTIFACT_BUDGET>
          Admit this many logical bytes per retained artifact when applying the plan
  -h, --help
          Print help
```


## `ravel pipeline recover`

```text
Mark a stopped runner interrupted; does not replay commands

Usage: ravel pipeline recover [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --project  Select the enclosing Project's Runtime instead of the repository
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

