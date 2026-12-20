# Opt-in trusted Windows CI

Build with `--features windows-host` for a native Windows binary, then run
`ravel pipeline run PIPELINE.toml --trusted-host` from a standalone
repository. The runner materializes only the frozen native Commit.
The supported first profile is serial native tasks: no Docker, Project
watch, cache reuse, isolated jobs, or protected Project validation.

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
`ravel pipeline recover RUN_ID`; recovery does not reexecute its tasks.

The process-lifetime mechanism was tested natively, including zero active
members and owner exit on both sides of assignment. The Windows pipeline
workflow separately checks the actual CLI, artifacts and Run receipts.
