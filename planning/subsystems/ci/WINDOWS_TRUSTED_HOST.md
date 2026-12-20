# Opt-in trusted Windows CI

Build with `--features windows-host` for a native Windows binary, then run
`ravel pipeline run PIPELINE.toml --trusted-host` from a standalone
repository. The runner materializes only the frozen native Commit.
For an explicitly selected Project Snapshot, use
`ravel pipeline run PIPELINE.toml --trusted-host --snapshot SNAPSHOT --component NAME`
from that Project. Ravel verifies and materializes the exact composition,
even when either independent worktree has uncommitted changes. The Project
Run is scoped to development and cannot authorize protected validation
or release promotion; its outputs are available with `pipeline artifacts
RUN_ID --project`. Use --retry-of RUN_ID with the same exact Snapshot,
configuration and pipeline to start a fresh retry of a failed, cancelled
or interrupted Windows Project development Run. The original Run is unchanged
and the retry remains ineligible for protected validation or release.
Proposal preview is also a non-authoritative development Run. It cannot
approve protected validation.

The default is serial. Explicit isolated jobs use independent task
worktrees and owned Windows Jobs for standalone Runs, Project development
and proposal preview. They do not provide a filesystem, credential, or
network sandbox. Windows host cache reuse, Docker and Project watches
remain outside this provider. [Native scheduler proof](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50684482639/job/156397299826)
checks dispatch order, equal outputs and coverage, not a speedup.

Use a native `.exe` name from the fixed Windows system tool directories,
an explicit absolute tool path, or an executable inside the captured task
directory. Ravel does not consult the ambient search path or start a shell
implicitly. Commands and their declared environment are trusted; this is
not file, credential, or network isolation.

The Ravel helper starts work only after its exact handle has joined the
owned Job. A successful direct child is insufficient: process accounting
must report zero active members before outputs are captured. Cancellation
and deadlines close the Job and record the controller's decision rather
than interpreting the exit code as success. Logs are drained with retained
size bounds. An interrupted Run can be marked with
`ravel pipeline recover RUN_ID` (add `--project` for a Project Run);
recovery does not reexecute its tasks.

The process-lifetime mechanism was tested natively, including zero active
members and owner exit on both sides of assignment. The Windows pipeline
workflow separately checks the actual CLI, artifacts and Run receipts.
