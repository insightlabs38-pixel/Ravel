# `ravel project`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Coordinate independent native repositories in a Project

Usage: ravel project [OPTIONS] <COMMAND>

Commands:
  delivery                   Trace an independent Commit through publication, Runs and recorded rollouts
  init                       Initialize a Project without converting any repository
  show                       Show identity, manifest version, and component bindings
  status                     Diagnose missing and mismatched local component bindings
  manifest                   Emit the portable Project manifest
  git-handoff                Publish one exact packed Git repository per selected Project component
  git-adopt                  Adopt receipt-pinned Git repositories as an independent native Project
  apply                      Apply an explicitly edited strict TOML manifest at an expected version
  workspace                  Select independently managed component working copies
  smartlog                   Show selected component pins, Snapshot history and coordinated Change Sets
  change-set                 Coordinate immutable Change revisions across components
  snapshot                   Prepare, publish, inspect, and compare exact Project Snapshots
  bisect                     Find a Project regression boundary from exact Runs; execute probes only on explicit request
  bisect-composition         Test controlled combinations of published component pins in an independent ledger
  trace-change               Trace an exact component edit and its fix across retained Project Snapshots
  backport-status            Compare release and upstream component histories for exact backport copies
  artifact-lineage           Follow exact artifact content backwards through recorded Project evidence
  inspect-bundle             Inspect declared Project bundle refs, Snapshots and scope without a restore
  check-bundle               Check every object and exact Snapshot pin without creating recovery repositories
  recover-bundle-paths       Recover exact mounted files without restoring an entire Project bundle
  inspect-release-archive    Read an offline release manifest and estimate required budgets without opening its payloads
  compare-release-archives   Compare independently pinned offline release manifests without reading source or outputs
  restore-release-source     Recover pinned native source without requiring or verifying archived outputs
  verify-release-archive     Verify a static release archive offline and optionally restore only its native source
  export-release-outputs     Restore exact selected output files from a release content bank, without a Runtime
  preview-release-archive    Serve verified outputs from an exact offline release, without loading its source
  preview-rollout-backup     Serve exact older rollout output as static files, without source or a Runtime
  rebuild-release-archive    Rebuild an independently pinned offline static release and compare its task outputs
  preview-proposal           Build and serve a private preview of an exact prepared proposal
  doctor                     Verify one published Snapshot ancestry, its bindings and exact native retention
  release-plan               Verify one full Run and show a coherent multi-service release plan without deploying
  release-compare            Compare recorded release inputs and service dependencies without starting anything
  release-preflight          Exercise exact trusted backend startup without activating a rollout
  release-preflight-recover  Remove interrupted preflight containers without touching serving routes
  rollout                    Manage a coherent generation of loopback static Project services
  frame-bundle               Reframe an exact raw Project bundle for selective file recovery
  unframe-bundle             Reconstruct and deep-check the exact canonical Project bundle
  bundle                     Export a published Snapshot and its complete portable ancestor closure
  bundle-refs                Export all or selected published refs and their exact ancestor closure
  verify-bundle-refs         Deep-check a multi-ref Project archive or thin increment in disposable scratch
  restore-refs               Restore every published ref from a multi-ref backup into a new directory
  bundle-delta               Write a compact increment from two exact multi-ref Project backup files
  bundle-delta-live          Export a thin increment directly from this Project's published refs
  expand-bundle              Reconstruct an exact full backup file from its base and increment
  verify-bundle              Deep-check a portable Project archive without keeping a restored workspace
  restore                    Verify a Project bundle and restore it into a new directory
  component                  Manage Project-local membership and machine bindings
  help                       Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

- [Part 1: `ravel project delivery` onward](project-1.md)
- [Part 2: `ravel project change-set export-review` onward](project-2.md)
- [Part 3: `ravel project compare-release-archives` onward](project-3.md)
- [Part 4: `ravel project unframe-bundle` onward](project-4.md)
